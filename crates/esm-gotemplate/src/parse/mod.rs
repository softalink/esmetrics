//! `text/template/parse/parse.go`.
mod lex;
mod node;
mod number;

use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) use node::{Arg, ArgKind, Branch, BranchKind, Command, List, Node, Number, Pipe, Tree};

use crate::Result;
use esm_runtime::gofmt::quote;
use lex::{Item, Kind, Lexer};

/// The parser and the execution recurse, so the nesting is limited. Go's limit is 10000 parentheses.
const MAX_DEPTH: usize = 200;

pub(crate) type Trees = BTreeMap<String, Tree>;

/// Parses `text`, which may define more templates than the one called `name`.
pub(crate) fn parse(name: &str, text: &str, has_function: &dyn Fn(&str) -> bool) -> Result<Trees> {
    let mut p = Parser {
        name,
        text: text.into(),
        lexer: Lexer::new(text),
        peeked: Vec::new(),
        last_line: 0,
        has_function,
        vars: vec!["$".to_owned()],
        trees: Trees::new(),
        action_line: 0,
        range_depth: 0,
        depth: 0,
    };
    let root = p.parse_root()?;
    p.add(name, root)?;
    Ok(p.trees)
}

struct Parser<'a> {
    name: &'a str,
    text: Arc<str>,
    lexer: Lexer<'a>,
    /// The items which were put back, the next one at the end.
    peeked: Vec<Item>,
    /// The line of the item read last from the lexer.
    last_line: usize,
    has_function: &'a dyn Fn(&str) -> bool,
    vars: Vec<String>,
    trees: Trees,
    action_line: usize,
    range_depth: usize,
    depth: usize,
}

/// What ends a list of nodes.
#[derive(Clone, Copy, PartialEq)]
enum End {
    End,
    Else,
}

impl End {
    fn text(self) -> &'static str {
        match self {
            End::End => "{{end}}",
            End::Else => "{{else}}",
        }
    }
}

enum Element {
    Node(Node),
    End(End, usize),
}

impl Parser<'_> {
    fn next(&mut self) -> Item {
        self.peeked.pop().unwrap_or_else(|| {
            let item = self.lexer.next_item();
            self.last_line = item.line;
            item
        })
    }

    fn next_non_space(&mut self) -> Item {
        loop {
            let item = self.next();
            if item.kind != Kind::Space {
                return item;
            }
        }
    }

    fn put_back(&mut self, item: Item) -> &Item {
        self.peeked.push(item);
        &self.peeked[self.peeked.len() - 1]
    }

    fn peek(&mut self) -> &Item {
        let item = self.next();
        self.put_back(item)
    }

    fn peek_non_space(&mut self) -> &Item {
        let item = self.next_non_space();
        self.put_back(item)
    }

    fn error<T>(&self, msg: impl std::fmt::Display) -> Result<T> {
        Err(format!("template: {}:{}: {msg}", self.name, self.last_line))
    }

    fn unexpected<T>(&self, item: &Item, context: &str) -> Result<T> {
        if item.kind != Kind::Error {
            return self.error(format_args!("unexpected {item} in {context}"));
        }
        let mut extra = String::new();
        if self.action_line != 0 && self.action_line != item.line {
            let action = if item.val.ends_with(" action") { "" } else { " in action" };
            extra = format!("{action} started at {}:{}", self.name, self.action_line);
        }
        self.error(format_args!("{item}{extra}"))
    }

    fn expect(&mut self, kinds: &[Kind], context: &str) -> Result<Item> {
        let item = self.next_non_space();
        if kinds.contains(&item.kind) { Ok(item) } else { self.unexpected(&item, context) }
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return self.error("max expression depth exceeded");
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    /// Registers a template, unless there is one already and this one is empty.
    fn add(&mut self, name: &str, root: List) -> Result<()> {
        if self.trees.get(name).is_none_or(|t| t.root.is_empty()) {
            let tree = Tree { parse_name: self.name.to_owned(), text: Arc::clone(&self.text), root };
            self.trees.insert(name.to_owned(), tree);
            return Ok(());
        }
        if root.is_empty() {
            return Ok(());
        }
        self.error(format_args!("template: multiple definition of template {}", quote(name)))
    }

    fn parse_root(&mut self) -> Result<List> {
        let mut root = List { pos: self.peek().pos, nodes: Vec::new() };
        while self.peek().kind != Kind::Eof {
            if self.peek().kind == Kind::LeftDelim {
                let delim = self.next();
                let item = self.next_non_space();
                if item.kind == Kind::Define {
                    self.parse_definition()?;
                    continue;
                }
                self.peeked.extend([item, delim]);
            }
            match self.text_or_action()? {
                Element::Node(n) => root.nodes.push(n),
                Element::End(end, _) => return self.error(format_args!("unexpected {}", end.text())),
            }
        }
        Ok(root)
    }

    /// Parses a list with its own variables, which ends with `{{end}}`, and registers it.
    fn parse_body(&mut self, name: &str, context: &str) -> Result<()> {
        let vars = std::mem::replace(&mut self.vars, vec!["$".to_owned()]);
        let range_depth = std::mem::take(&mut self.range_depth);
        let action_line = std::mem::take(&mut self.action_line);
        let (list, end, _) = self.item_list()?;
        if end == End::Else {
            return self.error(format_args!("unexpected {} in {context}", end.text()));
        }
        self.vars = vars;
        self.range_depth = range_depth;
        self.action_line = action_line;
        self.add(name, list)
    }

    fn parse_definition(&mut self) -> Result<()> {
        let context = "define clause";
        let (_, name) = self.template_name(context)?;
        self.expect(&[Kind::RightDelim], context)?;
        self.parse_body(&name, context)
    }

    fn unquote(&self, item: &Item) -> Result<String> {
        number::unquote_string(&item.val).or_else(|e| self.error(e))
    }

    /// The nodes up to `{{end}}` or `{{else}}`, whose position is returned too.
    fn item_list(&mut self) -> Result<(List, End, usize)> {
        let mut list = List { pos: self.peek_non_space().pos, nodes: Vec::new() };
        while self.peek_non_space().kind != Kind::Eof {
            match self.text_or_action()? {
                Element::Node(n) => list.nodes.push(n),
                Element::End(end, pos) => return Ok((list, end, pos)),
            }
        }
        self.error("unexpected EOF")
    }

    fn text_or_action(&mut self) -> Result<Element> {
        let item = self.next_non_space();
        match item.kind {
            Kind::Text => Ok(Element::Node(Node::Text { pos: item.pos, text: item.val })),
            Kind::LeftDelim => {
                self.action_line = item.line;
                let element = self.nested(Self::action)?;
                self.action_line = 0;
                Ok(element)
            }
            _ => self.unexpected(&item, "input"),
        }
    }

    fn action(&mut self) -> Result<Element> {
        let item = self.next_non_space();
        let node = match item.kind {
            Kind::Block => self.block_control()?,
            Kind::Break | Kind::Continue => self.loop_control(&item)?,
            Kind::Else => {
                let next = self.peek_non_space();
                if matches!(next.kind, Kind::If | Kind::With) {
                    return Ok(Element::End(End::Else, next.pos));
                }
                return Ok(Element::End(End::Else, self.expect(&[Kind::RightDelim], "else")?.pos));
            }
            Kind::End => return Ok(Element::End(End::End, self.expect(&[Kind::RightDelim], "end")?.pos)),
            Kind::If => self.branch(BranchKind::If)?,
            Kind::Range => self.branch(BranchKind::Range)?,
            Kind::With => self.branch(BranchKind::With)?,
            Kind::Template => self.template_control()?,
            _ => {
                let pos = item.pos;
                self.put_back(item);
                Node::Action { pos, pipe: self.pipeline("command", Kind::RightDelim)? }
            }
        };
        Ok(Element::Node(node))
    }

    fn loop_control(&mut self, item: &Item) -> Result<Node> {
        let name = format!("{{{{{}}}}}", item.val);
        self.expect(&[Kind::RightDelim], &name)?;
        if self.range_depth == 0 {
            return self.error(format_args!("{name} outside {{{{range}}}}"));
        }
        let pos = item.pos;
        Ok(if item.kind == Kind::Break { Node::Break { pos } } else { Node::Continue { pos } })
    }

    fn branch(&mut self, kind: BranchKind) -> Result<Node> {
        let vars = self.vars.len();
        let is_range = usize::from(kind == BranchKind::Range);
        let pipe = self.pipeline(kind.name(), Kind::RightDelim)?;
        self.range_depth += is_range;
        let (list, end, pos) = self.item_list()?;
        self.range_depth -= is_range;
        let mut else_list = None;
        if end == End::Else {
            let chained = match kind {
                BranchKind::If => Some(Kind::If),
                BranchKind::With => Some(Kind::With),
                BranchKind::Range => None,
            };
            if chained == Some(self.peek().kind) {
                self.next();
                let node = self.nested(|p| p.branch(kind))?;
                else_list = Some(List { pos, nodes: vec![node] });
            } else {
                let (list, end, _) = self.item_list()?;
                if end == End::Else {
                    return self.error(format_args!("expected end; found {}", end.text()));
                }
                else_list = Some(list);
            }
        }
        self.vars.truncate(vars);
        Ok(Node::Branch(Branch { kind, pipe, list, else_list }))
    }

    fn template_name(&mut self, context: &str) -> Result<(usize, String)> {
        let item = self.expect(&[Kind::String, Kind::RawString], context)?;
        Ok((item.pos, self.unquote(&item)?))
    }

    fn block_control(&mut self) -> Result<Node> {
        let context = "block clause";
        let (pos, name) = self.template_name(context)?;
        let pipe = self.pipeline(context, Kind::RightDelim)?;
        self.parse_body(&name, context)?;
        Ok(Node::Template { pos, name, pipe: Some(pipe) })
    }

    fn template_control(&mut self) -> Result<Node> {
        let context = "template clause";
        let (pos, name) = self.template_name(context)?;
        let item = self.next_non_space();
        let mut pipe = None;
        if item.kind != Kind::RightDelim {
            self.put_back(item);
            pipe = Some(self.pipeline(context, Kind::RightDelim)?);
        }
        Ok(Node::Template { pos, name, pipe })
    }

    /// The variables in front of a pipeline, and whether they are assigned.
    fn declarations(&mut self, context: &str) -> Result<(Vec<String>, bool)> {
        let mut decl = Vec::new();
        while self.peek_non_space().kind == Kind::Variable {
            let var = self.next();
            let after = self.peek().clone();
            let next = self.peek_non_space().clone();
            if matches!(next.kind, Kind::Assign | Kind::Declare) {
                self.next_non_space();
                self.vars.push(var.val.clone());
                decl.push(var.val);
                return Ok((decl, next.kind == Kind::Assign));
            }
            if next.kind != Kind::Char || next.val != "," {
                if after.kind == Kind::Space {
                    self.put_back(after);
                }
                self.put_back(var);
                break;
            }
            self.next_non_space();
            self.vars.push(var.val.clone());
            decl.push(var.val);
            if context != "range" || decl.len() >= 2 {
                return self.error(format_args!("too many declarations in {context}"));
            }
            if !matches!(self.peek_non_space().kind, Kind::Variable | Kind::RightDelim | Kind::RightParen) {
                return self.error("range can only initialize variables");
            }
        }
        Ok((decl, false))
    }

    fn pipeline(&mut self, context: &str, end: Kind) -> Result<Pipe> {
        let pos = self.peek_non_space().pos;
        let (decl, is_assign) = self.declarations(context)?;
        let mut cmds: Vec<Command> = Vec::new();
        loop {
            let item = self.next_non_space();
            if item.kind == end {
                break;
            }
            let starts_operand = matches!(
                item.kind,
                Kind::Bool
                    | Kind::CharConstant
                    | Kind::Dot
                    | Kind::Field
                    | Kind::Identifier
                    | Kind::Number
                    | Kind::Nil
                    | Kind::RawString
                    | Kind::String
                    | Kind::Variable
                    | Kind::LeftParen
            );
            if !starts_operand {
                return self.unexpected(&item, context);
            }
            self.put_back(item);
            cmds.push(self.command()?);
        }
        if cmds.is_empty() {
            return self.error(format_args!("missing value for {context}"));
        }
        let is_constant = |c: &Command| {
            use ArgKind::{Bool, Dot, Nil, Number, String};
            matches!(c.args[0].kind, Bool(_) | Dot | Nil | Number(_) | String { .. })
        };
        if let Some(i) = cmds[1..].iter().position(is_constant) {
            return self.error(format_args!("non executable command in pipeline stage {}", i + 2));
        }
        Ok(Pipe { pos, is_assign, decl, cmds })
    }

    fn command(&mut self) -> Result<Command> {
        let pos = self.peek_non_space().pos;
        let mut args = Vec::new();
        loop {
            self.peek_non_space();
            args.extend(self.operand()?);
            let item = self.next();
            match item.kind {
                Kind::Space => {}
                Kind::RightDelim | Kind::RightParen => {
                    self.put_back(item);
                    break;
                }
                Kind::Pipe => break,
                _ => return self.unexpected(&item, "operand"),
            }
        }
        if args.is_empty() {
            return self.error("empty command");
        }
        Ok(Command { pos, args })
    }

    /// A term with the fields behind it; `None` if there is no term.
    fn operand(&mut self) -> Result<Option<Arg>> {
        let Some(term) = self.term()? else { return Ok(None) };
        if self.peek().kind != Kind::Field {
            return Ok(Some(term));
        }
        let pos = self.peek().pos;
        let mut fields = Vec::new();
        while self.peek().kind == Kind::Field {
            fields.push(self.next().val[1..].to_owned());
        }
        let kind = match term.kind {
            ArgKind::Field(names) => ArgKind::Field([names, fields].concat()),
            ArgKind::Variable(names) => ArgKind::Variable([names, fields].concat()),
            ArgKind::Bool(_) | ArgKind::String { .. } | ArgKind::Number(_) | ArgKind::Nil | ArgKind::Dot => {
                return self.error(format_args!("unexpected . after term {}", quote(&term.to_string())));
            }
            _ => ArgKind::Chain(Box::new(term), fields),
        };
        Ok(Some(Arg { pos, kind }))
    }

    fn term(&mut self) -> Result<Option<Arg>> {
        let item = self.next_non_space();
        let pos = item.pos;
        let kind = match item.kind {
            Kind::Identifier => {
                if !(self.has_function)(&item.val) {
                    return self.error(format_args!("function {} not defined", quote(&item.val)));
                }
                ArgKind::Identifier(item.val)
            }
            Kind::Dot => ArgKind::Dot,
            Kind::Nil => ArgKind::Nil,
            Kind::Variable => {
                if !self.vars.contains(&item.val) {
                    return self.error(format_args!("undefined variable {}", quote(&item.val)));
                }
                ArgKind::Variable(vec![item.val])
            }
            Kind::Field => ArgKind::Field(vec![item.val[1..].to_owned()]),
            Kind::Bool => ArgKind::Bool(item.val == "true"),
            Kind::CharConstant => ArgKind::Number(number::parse_char(&item.val).or_else(|e| self.error(e))?),
            Kind::Number => ArgKind::Number(number::parse_number(&item.val).or_else(|e| self.error(e))?),
            Kind::LeftParen => ArgKind::Pipe(self.nested(|p| p.pipeline("parenthesized pipeline", Kind::RightParen))?),
            Kind::String | Kind::RawString => ArgKind::String { text: self.unquote(&item)?, quoted: item.val },
            _ => {
                self.put_back(item);
                return Ok(None);
            }
        };
        Ok(Some(Arg { pos, kind }))
    }
}
