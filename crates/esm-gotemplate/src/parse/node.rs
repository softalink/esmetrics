//! `text/template/parse/node.go`: the parse tree. Positions are byte offsets in the text of the tree.
use std::fmt::{Display, Formatter, Result};
use std::sync::Arc;

use esm_runtime::gofmt::quote;

/// A parsed template.
#[derive(Debug)]
pub(crate) struct Tree {
    /// The name of the template whose text was parsed, for errors.
    pub parse_name: String,
    pub text: Arc<str>,
    pub root: List,
}

#[derive(Debug, Default)]
pub(crate) struct List {
    pub pos: usize,
    pub nodes: Vec<Node>,
}

#[derive(Debug)]
pub(crate) enum Node {
    Text { pos: usize, text: String },
    Action { pos: usize, pipe: Pipe },
    Branch(Branch),
    Template { pos: usize, name: String, pipe: Option<Pipe> },
    Break { pos: usize },
    Continue { pos: usize },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BranchKind {
    If,
    Range,
    With,
}

impl BranchKind {
    pub fn name(self) -> &'static str {
        match self {
            BranchKind::If => "if",
            BranchKind::Range => "range",
            BranchKind::With => "with",
        }
    }
}

/// `if`, `range` or `with`.
#[derive(Debug)]
pub(crate) struct Branch {
    pub kind: BranchKind,
    pub pipe: Pipe,
    pub list: List,
    pub else_list: Option<List>,
}

#[derive(Debug)]
pub(crate) struct Pipe {
    pub pos: usize,
    /// Whether the variables are assigned, not declared.
    pub is_assign: bool,
    /// The names of the variables with the `$`.
    pub decl: Vec<String>,
    pub cmds: Vec<Command>,
}

#[derive(Debug)]
pub(crate) struct Command {
    pub pos: usize,
    /// Never empty.
    pub args: Vec<Arg>,
}

#[derive(Debug)]
pub(crate) struct Arg {
    pub pos: usize,
    pub kind: ArgKind,
}

#[derive(Debug)]
pub(crate) enum ArgKind {
    /// `.a.b`
    Field(Vec<String>),
    /// `$x.a.b`; the first one is the name of the variable.
    Variable(Vec<String>),
    /// `(pipeline).a.b`
    Chain(Box<Arg>, Vec<String>),
    /// The name of a function.
    Identifier(String),
    Dot,
    Nil,
    Bool(bool),
    Number(Number),
    /// A string and its source text with quotes.
    String {
        quoted: String,
        text: String,
    },
    Pipe(Pipe),
}

/// A number with all the types it can have.
#[derive(Clone, Debug, Default)]
pub(crate) struct Number {
    pub int: Option<i64>,
    pub float: Option<f64>,
    pub text: String,
}

impl List {
    /// `IsEmptyTree`: whether there is nothing but spaces.
    pub fn is_empty(&self) -> bool {
        self.nodes.iter().all(|n| matches!(n, Node::Text { text, .. } if text.trim().is_empty()))
    }
}

impl Node {
    pub fn pos(&self) -> usize {
        match self {
            Node::Text { pos, .. }
            | Node::Action { pos, .. }
            | Node::Template { pos, .. }
            | Node::Break { pos }
            | Node::Continue { pos } => *pos,
            Node::Branch(b) => b.pipe.pos,
        }
    }
}

impl Display for List {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        self.nodes.iter().try_for_each(|n| write!(f, "{n}"))
    }
}

impl Display for Node {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        match self {
            Node::Text { text, .. } => f.write_str(text),
            Node::Action { pipe, .. } => write!(f, "{{{{{pipe}}}}}"),
            Node::Branch(b) => {
                write!(f, "{{{{{} {}}}}}{}", b.kind.name(), b.pipe, b.list)?;
                if let Some(list) = &b.else_list {
                    write!(f, "{{{{else}}}}{list}")?;
                }
                f.write_str("{{end}}")
            }
            Node::Template { name, pipe, .. } => {
                write!(f, "{{{{template {}", quote(name))?;
                if let Some(pipe) = pipe {
                    write!(f, " {pipe}")?;
                }
                f.write_str("}}")
            }
            Node::Break { .. } => f.write_str("{{break}}"),
            Node::Continue { .. } => f.write_str("{{continue}}"),
        }
    }
}

impl Display for Pipe {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        if !self.decl.is_empty() {
            write!(f, "{} {} ", self.decl.join(", "), if self.is_assign { "=" } else { ":=" })?;
        }
        for (i, cmd) in self.cmds.iter().enumerate() {
            write!(f, "{}{cmd}", if i > 0 { " | " } else { "" })?;
        }
        Ok(())
    }
}

impl Display for Command {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        for (i, arg) in self.args.iter().enumerate() {
            write!(f, "{}{}", if i > 0 { " " } else { "" }, InParens(arg))?;
        }
        Ok(())
    }
}

/// An argument, with parentheses around pipelines.
struct InParens<'a>(&'a Arg);

impl Display for InParens<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        if matches!(self.0.kind, ArgKind::Pipe(_)) { write!(f, "({})", self.0) } else { write!(f, "{}", self.0) }
    }
}

impl Display for Arg {
    fn fmt(&self, f: &mut Formatter<'_>) -> Result {
        match &self.kind {
            ArgKind::Field(names) => names.iter().try_for_each(|n| write!(f, ".{n}")),
            ArgKind::Variable(names) => f.write_str(&names.join(".")),
            ArgKind::Chain(arg, names) => {
                write!(f, "{}", InParens(arg))?;
                names.iter().try_for_each(|n| write!(f, ".{n}"))
            }
            ArgKind::Identifier(name) => f.write_str(name),
            ArgKind::Dot => f.write_str("."),
            ArgKind::Nil => f.write_str("nil"),
            ArgKind::Bool(b) => write!(f, "{b}"),
            ArgKind::Number(n) => f.write_str(&n.text),
            ArgKind::String { quoted, .. } => f.write_str(quoted),
            ArgKind::Pipe(pipe) => write!(f, "{pipe}"),
        }
    }
}
