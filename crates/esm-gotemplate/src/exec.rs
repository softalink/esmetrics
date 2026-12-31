//! `text/template/exec.go`.
use esm_runtime::gofmt::quote;

use crate::Result;
use crate::fmt::sprint;
use crate::funcs::{ArgType, Func};
use crate::methods;
use crate::parse::{Arg, ArgKind, Branch, BranchKind, Command, List, Node, Number, Pipe, Tree};
use crate::template::Template;
use crate::time::Duration;
use crate::value::{Kind, Value};

/// The limit of nested nodes, over all the templates which call each other. It bounds the use of the stack.
/// Go allows 100000 nested templates.
const MAX_DEPTH: usize = 500;

/// Why the execution of a list ends early.
enum Stop {
    Error(String),
    Break,
    Continue,
}

type Eval<T> = std::result::Result<T, Stop>;

/// The node which is executed, for errors.
#[derive(Clone, Copy)]
enum At<'a> {
    Node(&'a Node),
    List(&'a List),
    Pipe(&'a Pipe),
    Command(&'a Command),
    Arg(&'a Arg),
}

impl At<'_> {
    /// The position and the text of the node.
    fn describe(self) -> (usize, String) {
        match self {
            At::Node(n) => (n.pos(), n.to_string()),
            At::List(l) => (l.pos, l.to_string()),
            At::Pipe(p) => (p.pos, p.to_string()),
            At::Command(c) => (c.pos, c.to_string()),
            At::Arg(a) => (a.pos, a.to_string()),
        }
    }
}

struct State<'a> {
    template: &'a Template,
    /// The name and the tree of the template which is executed.
    name: &'a str,
    tree: &'a Tree,
    at: At<'a>,
    vars: Vec<(&'a str, Value)>,
    out: String,
    depth: usize,
}

pub(crate) fn execute(template: &Template, name: &str, data: Value) -> Result<String> {
    let Some((name, tree)) = template.tree(name) else {
        return Err(format!("template: no template {}", quote(name)));
    };
    let vars = vec![("$", data.clone())];
    let mut s = State { template, name, tree, at: At::List(&tree.root), vars, out: String::new(), depth: 0 };
    match s.walk_list(&data, &tree.root) {
        Err(Stop::Error(e)) => Err(e),
        // The parser accepts `break` and `continue` only inside of `range`.
        _ => Ok(s.out),
    }
}

impl<'a> State<'a> {
    fn error<T>(&self, msg: impl std::fmt::Display) -> Eval<T> {
        let (pos, context) = self.at.describe();
        let text = self.tree.text.get(..pos).unwrap_or_default();
        let line = 1 + text.matches('\n').count();
        let column = text.len() - text.rfind('\n').map_or(0, |n| n + 1);
        Err(Stop::Error(format!(
            "template: {}:{line}:{column}: executing {} at <{context}>: {msg}",
            self.tree.parse_name,
            quote(self.name)
        )))
    }

    fn walk_list(&mut self, dot: &Value, list: &'a List) -> Eval<()> {
        self.at = At::List(list);
        list.nodes.iter().try_for_each(|n| self.walk(dot, n))
    }

    fn walk(&mut self, dot: &Value, node: &'a Node) -> Eval<()> {
        self.at = At::Node(node);
        if self.depth >= MAX_DEPTH {
            return self.error(format_args!("exceeded maximum template depth ({MAX_DEPTH})"));
        }
        self.depth += 1;
        let result = match node {
            Node::Text { text, .. } => {
                self.out.push_str(text);
                Ok(())
            }
            Node::Action { pipe, .. } => self.walk_action(dot, pipe),
            Node::Branch(b) if b.kind == BranchKind::Range => self.walk_range(dot, b),
            Node::Branch(b) => self.walk_if_or_with(dot, b),
            Node::Template { name, pipe, .. } => self.walk_template(dot, name, pipe.as_ref()),
            Node::Break { .. } => Err(Stop::Break),
            Node::Continue { .. } => Err(Stop::Continue),
        };
        self.depth -= 1;
        result
    }

    fn walk_action(&mut self, dot: &Value, pipe: &'a Pipe) -> Eval<()> {
        let v = self.eval_pipeline(dot, pipe)?;
        if pipe.decl.is_empty() {
            let shown = if matches!(v, Value::Invalid) { "<no value>".into() } else { v };
            self.out.push_str(&sprint(&[shown]));
        }
        Ok(())
    }

    /// Forgets the variables declared after `mark`.
    fn pop_vars(&mut self, mark: usize) {
        self.vars.drain(mark..);
    }

    fn walk_if_or_with(&mut self, dot: &Value, b: &'a Branch) -> Eval<()> {
        let mark = self.vars.len();
        let v = self.eval_pipeline(dot, &b.pipe)?;
        let result = if v.is_true() {
            self.walk_list(if b.kind == BranchKind::With { &v } else { dot }, &b.list)
        } else {
            b.else_list.as_ref().map_or(Ok(()), |list| self.walk_list(dot, list))
        };
        self.pop_vars(mark);
        result
    }

    /// The number of iterations over `v`.
    fn range_len(&self, v: &Value, decl: usize) -> Eval<usize> {
        let count = match v.kind() {
            Kind::Int => usize::try_from(v.as_int().unwrap_or(0)).unwrap_or(0),
            Kind::Uint => usize::try_from(v.as_uint().unwrap_or(0)).unwrap_or(usize::MAX),
            Kind::Map | Kind::Slice => return Ok(v.len().unwrap_or(0)),
            Kind::Invalid | Kind::Interface => return Ok(0),
            _ => return self.error(format_args!("range can't iterate over {}", shown(v))),
        };
        if decl > 1 {
            return self.error(format_args!("can't use {} to iterate over more than one variable", shown(v)));
        }
        Ok(count)
    }

    fn walk_range(&mut self, dot: &Value, b: &'a Branch) -> Eval<()> {
        let mark = self.vars.len();
        let v = self.eval_pipeline(dot, &b.pipe)?;
        let count = self.range_len(&v, b.pipe.decl.len())?;
        let keys: Vec<&String> = match &v {
            Value::StrMap(m) => m.keys().collect(),
            Value::AnyMap(m) => m.keys().collect(),
            _ => Vec::new(),
        };
        for i in 0..count {
            let (index, elem) = match &v {
                Value::List { items, .. } => (Value::Int(i as i64), items[i].clone()),
                Value::StrMap(m) => (keys[i].as_str().into(), m[keys[i]].as_str().into()),
                Value::AnyMap(m) => (keys[i].as_str().into(), m[keys[i]].clone()),
                _ => (Value::Invalid, number_like(&v, i)),
            };
            match self.iterate(b, index, elem) {
                Ok(()) | Err(Stop::Continue) => {}
                Err(Stop::Break) => break,
                Err(e) => return Err(e),
            }
        }
        if count == 0
            && let Some(list) = &b.else_list
        {
            self.walk_list(dot, list)?;
        }
        self.pop_vars(mark);
        Ok(())
    }

    fn iterate(&mut self, b: &'a Branch, index: Value, elem: Value) -> Eval<()> {
        let (mark, depth) = (self.vars.len(), self.depth);
        let decl = &b.pipe.decl;
        let values = if decl.len() > 1 { vec![index, elem.clone()] } else { vec![elem.clone()] };
        for (i, (name, value)) in decl.iter().zip(values).enumerate() {
            if b.pipe.is_assign {
                self.set_var(name, value)?;
            } else {
                // The pipeline declared the variables.
                self.vars[mark - decl.len() + i].1 = value;
            }
        }
        let result = self.walk_list(&elem, &b.list);
        // `break` and `continue` leave nested lists.
        self.pop_vars(mark);
        self.depth = depth;
        result
    }

    fn walk_template(&mut self, dot: &Value, name: &str, pipe: Option<&'a Pipe>) -> Eval<()> {
        let template = self.template;
        let Some((name, tree)) = template.tree(name) else {
            return self.error(format_args!("template {} not defined", quote(name)));
        };
        let dot = pipe.map_or(Ok(Value::Invalid), |p| self.eval_pipeline(dot, p))?;
        let vars = std::mem::replace(&mut self.vars, vec![("$", dot.clone())]);
        let caller = (std::mem::replace(&mut self.name, name), std::mem::replace(&mut self.tree, tree));
        self.walk_list(&dot, &tree.root)?;
        (self.name, self.tree) = caller;
        self.vars = vars;
        Ok(())
    }

    fn var_index(&self, name: &str) -> Eval<usize> {
        match self.vars.iter().rposition(|(n, _)| *n == name) {
            Some(i) => Ok(i),
            None => self.error(format_args!("undefined variable: {name}")),
        }
    }

    fn set_var(&mut self, name: &str, value: Value) -> Eval<()> {
        let i = self.var_index(name)?;
        self.vars[i].1 = value;
        Ok(())
    }

    fn eval_pipeline(&mut self, dot: &Value, pipe: &'a Pipe) -> Eval<Value> {
        self.at = At::Pipe(pipe);
        let mut value = None;
        for cmd in &pipe.cmds {
            value = Some(self.eval_command(dot, cmd, value)?.unwrap_interface());
        }
        let value = value.unwrap_or(Value::Invalid);
        for name in &pipe.decl {
            if pipe.is_assign {
                self.set_var(name, value.clone())?;
            } else {
                self.vars.push((name, value.clone()));
            }
        }
        Ok(value)
    }

    fn check_no_args(&self, args: &[Arg], last: Option<&Value>, first: &Arg) -> Eval<()> {
        if args.is_empty() && last.is_none() {
            return Ok(());
        }
        self.error(format_args!("can't give argument to non-function {first}"))
    }

    /// `last` is the result of the previous command, which is the last argument.
    fn eval_command(&mut self, dot: &Value, cmd: &'a Command, last: Option<Value>) -> Eval<Value> {
        let (first, args) = (&cmd.args[0], &cmd.args[1..]);
        if !matches!(first.kind, ArgKind::Pipe(_)) {
            self.at = At::Arg(first);
        }
        match &first.kind {
            ArgKind::Field(_) | ArgKind::Chain(..) => return self.eval_fields(dot, first, args, last),
            ArgKind::Variable(names) if names.len() > 1 => return self.eval_fields(dot, first, args, last),
            ArgKind::Identifier(name) => return self.eval_function(dot, name, At::Command(cmd), args, last),
            _ => self.check_no_args(args, last.as_ref(), first)?,
        }
        match &first.kind {
            ArgKind::Variable(names) => Ok(self.vars[self.var_index(&names[0])?].1.clone()),
            ArgKind::Pipe(pipe) => self.eval_pipeline(dot, pipe),
            ArgKind::Bool(b) => Ok(Value::Bool(*b)),
            ArgKind::Dot => Ok(dot.clone()),
            ArgKind::Number(n) => self.ideal_constant(n),
            ArgKind::String { text, .. } => Ok(text.as_str().into()),
            _ => self.error("nil is not a command"),
        }
    }

    /// The value of a number where no type is wanted.
    fn ideal_constant(&self, n: &Number) -> Eval<Value> {
        let text = n.text.as_str();
        let is_hex = text.len() > 2 && (text.starts_with("0x") || text.starts_with("0X"));
        let is_float = !is_hex && !text.starts_with('\'') && text.contains(['.', 'e', 'E', 'p', 'P']);
        match n.float.filter(|_| is_float) {
            Some(f) => Ok(Value::Float(f)),
            None => n.int.map(Value::Int).map_or_else(|| self.error(format_args!("{text} overflows int")), Ok),
        }
    }

    /// Fields of the dot, of a variable or of a pipeline in parentheses.
    fn eval_fields(&mut self, dot: &Value, node: &'a Arg, args: &'a [Arg], last: Option<Value>) -> Eval<Value> {
        self.at = At::Arg(node);
        let (mut receiver, names) = match &node.kind {
            ArgKind::Field(names) => (dot.clone(), names.as_slice()),
            ArgKind::Variable(names) => (self.vars[self.var_index(&names[0])?].1.clone(), &names[1..]),
            ArgKind::Chain(arg, names) => (self.eval_arg(dot, None, arg)?, names.as_slice()),
            _ => (Value::Invalid, &[][..]),
        };
        let Some((name, inner)) = names.split_last() else { return Ok(receiver) };
        for name in inner {
            receiver = self.eval_field(dot, name, node, &[], None, &receiver)?;
        }
        self.eval_field(dot, name, node, args, last, &receiver)
    }

    fn eval_field(
        &mut self,
        dot: &Value,
        name: &str,
        node: &'a Arg,
        args: &'a [Arg],
        last: Option<Value>,
        receiver: &Value,
    ) -> Eval<Value> {
        if let Some(method) = methods::find(receiver, name) {
            return self.eval_call(dot, &method, false, At::Arg(node), name, args, last);
        }
        let has_args = !args.is_empty() || last.is_some();
        let value = match receiver {
            Value::Invalid => return Ok(Value::Invalid),
            Value::Nil => return self.error(format_args!("nil pointer evaluating interface {{}}.{name}")),
            Value::Struct(s) => {
                let field = s.field(name).cloned();
                if field.is_some() && has_args {
                    return self.error(format_args!("{name} has arguments but cannot be invoked as function"));
                }
                field
            }
            Value::StrMap(_) | Value::AnyMap(_) if has_args => {
                return self.error(format_args!("{name} is not a method but has arguments"));
            }
            Value::StrMap(m) => Some(m.get(name).map_or("", String::as_str).into()),
            Value::AnyMap(m) => Some(m.get(name).cloned().unwrap_or(Value::Nil)),
            _ => None,
        };
        let type_name = receiver.type_name();
        value.map_or_else(|| self.error(format_args!("can't evaluate field {name} in type {type_name}")), Ok)
    }

    fn eval_function(
        &mut self,
        dot: &Value,
        name: &'a str,
        node: At<'a>,
        args: &'a [Arg],
        last: Option<Value>,
    ) -> Eval<Value> {
        let template = self.template;
        match template.func(name) {
            Some((f, is_builtin)) => self.eval_call(dot, f, is_builtin, node, name, args, last),
            None => self.error(format_args!("{} is not a defined function", quote(name))),
        }
    }

    #[allow(clippy::too_many_arguments)] // As in Go.
    fn eval_call(
        &mut self,
        dot: &Value,
        f: &Func,
        is_builtin: bool,
        node: At<'a>,
        name: &str,
        args: &'a [Arg],
        last: Option<Value>,
    ) -> Eval<Value> {
        let n = args.len() + usize::from(last.is_some());
        let params = f.params.len();
        if f.is_variadic && n + 1 < params {
            let (want, got) = (params - 1, args.len());
            return self.error(format_args!("wrong number of args for {name}: want at least {want} got {got}"));
        }
        if !f.is_variadic && n != params {
            return self.error(format_args!("wrong number of args for {name}: want {params} got {n}"));
        }
        if let Some(e) = &f.unusable {
            return self.error(e);
        }
        if is_builtin && matches!(name, "and" | "or") {
            return self.eval_and_or(dot, name == "or", args, last);
        }
        // The last parameter of a variadic function takes the rest.
        let param = |i: usize| f.params[i.min(params - 1)];
        let mut values = Vec::with_capacity(n);
        for (i, arg) in args.iter().enumerate() {
            values.push(self.eval_arg(dot, Some(param(i)), arg)?);
        }
        if let Some(last) = last {
            values.push(self.validate(last, param(args.len()))?);
        }
        let result = match values.first() {
            Some(callee) if is_builtin && name == "call" && !matches!(callee, Value::Nil | Value::Invalid) => {
                let text = args.first().map_or_else(|| shown(callee), ToString::to_string);
                Err(format!("non-function {text} of type {}", callee.type_name()))
            }
            _ => f.call(&values),
        };
        result.or_else(|e| {
            self.at = node;
            self.error(format_args!("error calling {name}: {e}"))
        })
    }

    /// The arguments after the deciding one aren't evaluated.
    fn eval_and_or(&mut self, dot: &Value, is_or: bool, args: &'a [Arg], last: Option<Value>) -> Eval<Value> {
        let mut value = Value::Invalid;
        for arg in args {
            value = self.eval_arg(dot, Some(ArgType::Raw), arg)?;
            if value.is_true() == is_or {
                return Ok(value);
            }
        }
        Ok(last.unwrap_or(value))
    }

    fn validate(&self, value: Value, wanted: ArgType) -> Eval<Value> {
        if wanted == ArgType::Raw {
            return Ok(value);
        }
        if matches!(value, Value::Invalid) {
            let nil = wanted.nil();
            return nil.map_or_else(|| self.error(format_args!("invalid value; expected {}", wanted.name())), Ok);
        }
        let name = value.type_name();
        if wanted == ArgType::Any || name == wanted.name() {
            return Ok(value);
        }
        self.error(format_args!("wrong type for value; expected {}; got {name}", wanted.name()))
    }

    /// Without a type, any value is accepted.
    fn eval_arg(&mut self, dot: &Value, wanted: Option<ArgType>, arg: &'a Arg) -> Eval<Value> {
        self.at = At::Arg(arg);
        let wanted_type = wanted.unwrap_or(ArgType::Raw);
        let value = match &arg.kind {
            ArgKind::Dot => dot.clone(),
            ArgKind::Field(_) | ArgKind::Chain(..) => self.eval_fields(dot, arg, &[], None)?,
            ArgKind::Variable(names) if names.len() > 1 => self.eval_fields(dot, arg, &[], None)?,
            ArgKind::Variable(names) => self.vars[self.var_index(&names[0])?].1.clone(),
            ArgKind::Pipe(pipe) => self.eval_pipeline(dot, pipe)?,
            ArgKind::Identifier(name) => self.eval_function(dot, name, At::Arg(arg), &[], None)?,
            ArgKind::Nil => {
                let nil = wanted_type.nil();
                return nil.map_or_else(|| self.error(format_args!("cannot assign nil to {}", wanted_type.name())), Ok);
            }
            _ => return self.eval_constant(wanted_type, arg),
        };
        self.validate(value, wanted_type)
    }

    fn eval_constant(&self, wanted: ArgType, arg: &Arg) -> Eval<Value> {
        let number = if let ArgKind::Number(n) = &arg.kind { Some(n) } else { None };
        let int = number.and_then(|n| n.int);
        let (value, expected) = match (wanted, &arg.kind) {
            (ArgType::Any | ArgType::Raw, ArgKind::Number(n)) => return self.ideal_constant(n),
            (ArgType::Any | ArgType::Raw, ArgKind::Bool(b)) => return Ok(Value::Bool(*b)),
            (ArgType::Any | ArgType::Raw | ArgType::String, ArgKind::String { text, .. }) => {
                return Ok(text.as_str().into());
            }
            (ArgType::Named(name), _) => {
                return self.error(format_args!("can't handle {arg} for arg of type {name}"));
            }
            (ArgType::Float, _) => (number.and_then(|n| n.float).map(Value::Float), "float"),
            (ArgType::Int, _) => (int.map(Value::Int), "integer"),
            (ArgType::Duration, _) => (int.map(|n| Value::Duration(Duration(n))), "integer"),
            _ => (None, "string"),
        };
        value.map_or_else(|| self.error(format_args!("expected {expected}; found {arg}")), Ok)
    }
}

/// The value as `%v` prints it.
fn shown(v: &Value) -> String {
    sprint(std::slice::from_ref(v))
}

/// The number `i` with the type of `v`.
fn number_like(v: &Value, i: usize) -> Value {
    let n = i as i64;
    match v {
        Value::Int64(_) => Value::Int64(n),
        Value::Uint8(_) => Value::Uint8(i as u8),
        Value::Uint64(_) => Value::Uint64(i as u64),
        Value::Duration(_) => Value::Duration(Duration(n)),
        Value::Month(_) => Value::Month(n),
        Value::Weekday(_) => Value::Weekday(n),
        _ => Value::Int(n),
    }
}
