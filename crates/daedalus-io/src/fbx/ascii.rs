//! The text form of FBX 7, read into the tree fbxcel makes of a binary file, so one reader serves both.
//!
//! A node is `Name:`, its values and its children in braces; a value is a number, a quoted string, a bare word (`T`, `Y`)
//! or an array, `*count { a: number, number, ... }`. Values run on over a line break only after a comma; `;` starts a
//! comment. Whole numbers are kept as 64-bit integers and the rest as doubles (the reader takes any type of number).

use crate::IoError;
use fbxcel::low::v7400::AttributeValue;
use fbxcel::tree::v7400::{NodeHandle, NodeId, Tree};

enum Token {
    /// A node's name, its colon taken.
    Name(String),
    Str(String),
    Num(String),
    /// A bare word, such as `T` or `Y`.
    Word(String),
    Star,
    Open,
    Close,
    Comma,
    Line,
}

struct Lexer<'t> {
    text: &'t [u8],
    at: usize,
    line: usize,
    /// A token read ahead and given back.
    back: Option<Token>,
}

impl Lexer<'_> {
    fn error(&self, what: &str) -> IoError {
        IoError::Parse(format!("FBX text, line {}: {what}", self.line))
    }

    /// The length of the run of bytes from where the lexer is that `keep` keeps, stepped over.
    fn run(&mut self, keep: impl Fn(u8) -> bool) -> usize {
        let n = self.text[self.at..].iter().take_while(|&&c| keep(c)).count();
        self.at += n;
        n
    }

    fn next(&mut self) -> Result<Option<Token>, IoError> {
        if let Some(t) = self.back.take() {
            return Ok(Some(t));
        }
        loop {
            let Some(&c) = self.text.get(self.at) else { return Ok(None) };
            let start = self.at;
            self.at += 1;
            let token = match c {
                b' ' | b'\t' | b'\r' => continue,
                b'\n' => {
                    self.line += 1;
                    Token::Line
                }
                b';' => {
                    self.run(|c| c != b'\n');
                    continue;
                }
                b'{' => Token::Open,
                b'}' => Token::Close,
                b',' => Token::Comma,
                b'*' => Token::Star,
                b'"' => {
                    let n = self.run(|c| c != b'"');
                    if self.at == self.text.len() {
                        return Err(self.error("a string is not closed"));
                    }
                    self.at += 1;
                    let s = &self.text[start + 1..start + 1 + n];
                    self.line += s.iter().filter(|&&c| c == b'\n').count();
                    Token::Str(String::from_utf8_lossy(s).into_owned())
                }
                b'0'..=b'9' | b'-' | b'+' | b'.' => {
                    self.run(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-'));
                    Token::Num(String::from_utf8_lossy(&self.text[start..self.at]).into_owned())
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    self.run(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'|'));
                    let word = String::from_utf8_lossy(&self.text[start..self.at]).into_owned();
                    self.run(|c| c == b' ' || c == b'\t');
                    if self.text.get(self.at) == Some(&b':') {
                        self.at += 1;
                        Token::Name(word)
                    } else {
                        Token::Word(word)
                    }
                }
                c => return Err(self.error(&format!("'{}' belongs to no value or name", char::from(c).escape_default()))),
            };
            return Ok(Some(token));
        }
    }
}

/// A number as written: whole, or with a point or exponent.
enum Number {
    Whole(i64),
    Real(f64),
}

impl From<Number> for AttributeValue {
    fn from(n: Number) -> Self {
        match n {
            Number::Whole(i) => AttributeValue::I64(i),
            Number::Real(x) => AttributeValue::F64(x),
        }
    }
}

fn parse_number(lex: &Lexer, text: &str) -> Result<Number, IoError> {
    if let Ok(i) = text.parse::<i64>() {
        return Ok(Number::Whole(i));
    }
    text.parse::<f64>().map(Number::Real).map_err(|_| lex.error(&format!("{text} is not a number")))
}

/// The array after a `*`: its count (not trusted), then `{ a: ... }`.
fn array(lex: &mut Lexer) -> Result<AttributeValue, IoError> {
    if !matches!(lex.next()?, Some(Token::Num(_))) || !matches!(lex.next()?, Some(Token::Open)) {
        return Err(lex.error("an array is not `*count {`"));
    }
    let (mut ints, mut floats): (Vec<i64>, Option<Vec<f64>>) = (Vec::new(), None);
    let mut named = false;
    loop {
        match lex.next()? {
            Some(Token::Close) => break,
            Some(Token::Line | Token::Comma) => {}
            Some(Token::Name(a)) if a == "a" && !named => named = true,
            Some(Token::Num(t)) if named => match (parse_number(lex, &t)?, &mut floats) {
                (Number::Whole(i), None) => ints.push(i),
                (Number::Whole(i), Some(f)) => f.push(i as f64),
                (Number::Real(x), f) => f.get_or_insert_with(|| ints.iter().map(|&i| i as f64).collect()).push(x),
            },
            _ => return Err(lex.error("an array holds something other than numbers after `a:`")),
        }
    }
    Ok(match floats {
        Some(f) => AttributeValue::ArrF64(f),
        None => AttributeValue::ArrI64(ints),
    })
}

/// Reads a node's values into `node`, up to the end of its line or the brace that opens its children (true then).
fn values(lex: &mut Lexer, tree: &mut Tree, node: NodeId) -> Result<bool, IoError> {
    let mut after_comma = false;
    loop {
        let value = match lex.next()? {
            None => return Ok(false),
            Some(Token::Line) if after_comma => continue,
            Some(Token::Line) => return Ok(false),
            Some(Token::Comma) => {
                after_comma = true;
                continue;
            }
            Some(Token::Open) => return Ok(true),
            Some(Token::Close) => {
                lex.back = Some(Token::Close);
                return Ok(false);
            }
            Some(Token::Str(s) | Token::Word(s)) => AttributeValue::String(s),
            Some(Token::Num(t)) => parse_number(lex, &t)?.into(),
            Some(Token::Star) => array(lex)?,
            Some(Token::Name(n)) => return Err(lex.error(&format!("{n}: begins where a value belongs"))),
        };
        tree.append_attribute(node, value);
        after_comma = false;
    }
}

/// Refuses a file whose header says it is older than version 7 (`version` its `FBXVersion` node).
fn refuse_before_7(version: NodeHandle) -> Result<(), IoError> {
    if version.attributes().first().and_then(super::number).is_some_and(|v| v < 7000.0) {
        return Err(IoError::Unsupported("FBX before version 7".into()));
    }
    Ok(())
}

/// The tree of a text FBX file; refused when it is not one (or not well formed), or is older than version 7. The version is
/// checked as soon as the header gives it, as older files lay their values out in ways this reader does not take.
pub(super) fn parse(bytes: &[u8]) -> Result<Tree, IoError> {
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut lex = Lexer { text, at: 0, line: 1, back: None };
    let mut tree = Tree::default();
    let root = tree.root().node_id();
    let mut open = vec![root];
    while let Some(token) = lex.next()? {
        let parent = *open.last().unwrap_or(&root);
        match token {
            Token::Line | Token::Comma => {}
            Token::Name(name) => {
                let in_header = open.len() == 2 && parent.to_handle(&tree).name() == "FBXHeaderExtension";
                let node = tree.append_new(parent, &name);
                let has_children = values(&mut lex, &mut tree, node)?;
                if in_header && name == "FBXVersion" {
                    refuse_before_7(node.to_handle(&tree))?;
                }
                if has_children {
                    open.push(node);
                }
            }
            Token::Close if open.len() > 1 => {
                open.pop();
            }
            Token::Close => return Err(lex.error("a '}' closes nothing")),
            _ => return Err(lex.error("a value where a node's name belongs (neither binary FBX nor its text form)")),
        }
    }
    if open.len() > 1 {
        return Err(lex.error("a '{' is not closed"));
    }
    Ok(tree)
}
