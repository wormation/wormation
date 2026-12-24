use serde_json::Value;

use crate::ExprError;

const TOKEN_LIMIT: usize = 512;
pub const EXPRESSION_LIMIT: usize = 16_384;
const DEPTH_LIMIT: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    Coalesce,
    Not,
}

#[derive(Debug, PartialEq)]
enum Token<'a> {
    End,
    Ident(&'a str),
    Literal(Value),
    Op(Op),
    Dot,
    Comma,
    Question,
    Colon,
    OpenParen,
    CloseParen,
    OpenBracket,
    CloseBracket,
    OpenBrace,
    CloseBrace,
}

#[derive(Debug)]
pub enum Expr<'a> {
    Literal(Value),
    Variable(&'a str),
    Array(Vec<Expr<'a>>),
    Object(Vec<(String, Expr<'a>)>),
    Unary(Op, Box<Expr<'a>>),
    Binary(Op, Box<Expr<'a>>, Box<Expr<'a>>),
    If(Box<Expr<'a>>, Box<Expr<'a>>, Box<Expr<'a>>),
    Member(Box<Expr<'a>>, Box<Expr<'a>>),
    Call(&'a str, Option<Box<Expr<'a>>>, Vec<Expr<'a>>),
}

struct Lexer<'a> {
    source: &'a str,
    rest: &'a str,
    count: usize,
}

impl Lexer<'_> {
    fn error(&self) -> ExprError {
        ExprError::Syntax(self.source.to_owned())
    }

    fn string(&mut self, quote: char) -> Result<Value, ExprError> {
        let mut escaped = false;
        let end = self
            .rest
            .char_indices()
            .find_map(|(i, ch)| {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == quote {
                    return Some(i);
                }
                None
            })
            .ok_or_else(|| self.error())?;
        let inner = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        let json = if quote == '"' {
            format!("\"{inner}\"")
        } else {
            let mut json = String::with_capacity(inner.len() + 2);
            json.push('"');
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                match ch {
                    '"' => json.push_str("\\\""),
                    '\\' => {
                        let escaped = chars.next().ok_or_else(|| self.error())?;
                        if escaped != '\'' {
                            json.push('\\');
                        }
                        json.push(escaped);
                    }
                    _ => json.push(ch),
                }
            }
            json.push('"');
            json
        };
        serde_json::from_str(&json).map_err(|_| self.error())
    }

    fn number(&mut self, start: &'_ str) -> Result<Value, ExprError> {
        let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
        let mut len = digits(start);
        if start.as_bytes().get(len) == Some(&b'.')
            && start
                .as_bytes()
                .get(len + 1)
                .is_some_and(u8::is_ascii_digit)
        {
            len += 1 + digits(&start[len + 1..]);
        }
        if matches!(start.as_bytes().get(len), Some(b'e' | b'E')) {
            len += 1;
            if matches!(start.as_bytes().get(len), Some(b'+' | b'-')) {
                len += 1;
            }
            len += digits(&start[len..]);
        }
        let value = serde_json::from_str(&start[..len]).map_err(|_| self.error())?;
        // `start` and `rest` are slices of the same source. The token must
        // advance by the remaining bytes after its already-consumed first digit.
        self.rest = &self.rest[len - 1..];
        Ok(value)
    }

    fn take(&mut self, expected: char) -> bool {
        if let Some(rest) = self.rest.strip_prefix(expected) {
            self.rest = rest;
            true
        } else {
            false
        }
    }
}

impl<'a> Lexer<'a> {
    fn next(&mut self) -> Result<Token<'a>, ExprError> {
        self.rest = self.rest.trim_start();
        let start = self.rest;
        let Some(ch) = start.chars().next() else {
            return Ok(Token::End);
        };
        self.count += 1;
        if self.count > TOKEN_LIMIT {
            return Err(ExprError::Limit("expression token count"));
        }
        self.rest = &start[ch.len_utf8()..];
        let token = match ch {
            '\'' | '"' => Token::Literal(self.string(ch)?),
            '0'..='9' => Token::Literal(self.number(start)?),
            '.' => Token::Dot,
            ',' => Token::Comma,
            '?' if self.take('?') => Token::Op(Op::Coalesce),
            '?' => Token::Question,
            ':' => Token::Colon,
            '(' => Token::OpenParen,
            ')' => Token::CloseParen,
            '[' => Token::OpenBracket,
            ']' => Token::CloseBracket,
            '{' => Token::OpenBrace,
            '}' => Token::CloseBrace,
            '+' => Token::Op(Op::Add),
            '-' => Token::Op(Op::Subtract),
            '*' => Token::Op(Op::Multiply),
            '/' => Token::Op(Op::Divide),
            '%' => Token::Op(Op::Modulo),
            '=' if self.take('=') => {
                self.take('=');
                Token::Op(Op::Equal)
            }
            '!' if self.take('=') => {
                self.take('=');
                Token::Op(Op::NotEqual)
            }
            '!' => Token::Op(Op::Not),
            '<' if self.take('=') => Token::Op(Op::LessEqual),
            '<' => Token::Op(Op::Less),
            '>' if self.take('=') => Token::Op(Op::GreaterEqual),
            '>' => Token::Op(Op::Greater),
            '&' if self.take('&') => Token::Op(Op::And),
            '|' if self.take('|') => Token::Op(Op::Or),
            ch if ch.is_alphabetic() || matches!(ch, '_' | '$') => {
                let len = start
                    .char_indices()
                    .find_map(|(i, ch)| (!identifier_char(ch)).then_some(i))
                    .unwrap_or(start.len());
                self.rest = &start[len..];
                match &start[..len] {
                    "true" => Token::Literal(Value::Bool(true)),
                    "false" => Token::Literal(Value::Bool(false)),
                    "null" => Token::Literal(Value::Null),
                    ident => Token::Ident(ident),
                }
            }
            _ => return Err(self.error()),
        };
        Ok(token)
    }
}

pub fn identifier_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '$')
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    token: Token<'a>,
}

impl<'a> Parser<'a> {
    fn next(&mut self) -> Result<Token<'a>, ExprError> {
        let next = self.lexer.next()?;
        Ok(std::mem::replace(&mut self.token, next))
    }

    fn expect(&mut self, token: Token<'_>) -> Result<(), ExprError> {
        if self.token != token {
            return Err(self.lexer.error());
        }
        self.next()?;
        Ok(())
    }

    fn list<T>(
        &mut self,
        close: Token<'_>,
        mut entry: impl FnMut(&mut Self) -> Result<T, ExprError>,
    ) -> Result<Vec<T>, ExprError> {
        let mut list = Vec::new();
        while self.token != close {
            list.push(entry(self)?);
            if self.token != Token::Comma {
                break;
            }
            self.next()?;
        }
        self.expect(close)?;
        Ok(list)
    }

    fn expression(&mut self, min: u8, depth: usize) -> Result<Expr<'a>, ExprError> {
        if depth >= DEPTH_LIMIT {
            return Err(ExprError::Limit("expression nesting"));
        }
        let next_depth = depth + 1;
        let mut left = match self.next()? {
            Token::Literal(value) => Expr::Literal(value),
            Token::Ident(name) if self.token == Token::OpenParen => {
                self.next()?;
                Expr::Call(
                    name,
                    None,
                    self.list(Token::CloseParen, |p| p.expression(0, next_depth))?,
                )
            }
            Token::Ident(name) => Expr::Variable(name),
            Token::Op(op @ (Op::Subtract | Op::Add | Op::Not)) => {
                Expr::Unary(op, Box::new(self.expression(8, next_depth)?))
            }
            Token::OpenParen => {
                let expr = self.expression(0, next_depth)?;
                self.expect(Token::CloseParen)?;
                expr
            }
            Token::OpenBracket => {
                Expr::Array(self.list(Token::CloseBracket, |p| p.expression(0, next_depth))?)
            }
            Token::OpenBrace => Expr::Object(self.list(Token::CloseBrace, |p| {
                let key = match p.next()? {
                    Token::Ident(name) => name.to_owned(),
                    Token::Literal(Value::String(name)) => name,
                    Token::Literal(Value::Bool(value)) => value.to_string(),
                    Token::Literal(Value::Null) => "null".into(),
                    _ => return Err(p.lexer.error()),
                };
                p.expect(Token::Colon)?;
                Ok((key, p.expression(0, next_depth)?))
            })?),
            _ => return Err(self.lexer.error()),
        };
        loop {
            left = match self.token {
                Token::Dot => {
                    self.next()?;
                    let name = match self.next()? {
                        Token::Ident(name) => name,
                        Token::Literal(Value::Bool(true)) => "true",
                        Token::Literal(Value::Bool(false)) => "false",
                        Token::Literal(Value::Null) => "null",
                        _ => return Err(self.lexer.error()),
                    };
                    if self.token == Token::OpenParen {
                        self.next()?;
                        Expr::Call(
                            name,
                            Some(Box::new(left)),
                            self.list(Token::CloseParen, |p| p.expression(0, next_depth))?,
                        )
                    } else {
                        Expr::Member(Box::new(left), Box::new(Expr::Literal(name.into())))
                    }
                }
                Token::OpenBracket => {
                    self.next()?;
                    let key = self.expression(0, next_depth)?;
                    self.expect(Token::CloseBracket)?;
                    Expr::Member(Box::new(left), Box::new(key))
                }
                Token::Question if min == 0 => {
                    self.next()?;
                    let yes = self.expression(0, next_depth)?;
                    self.expect(Token::Colon)?;
                    let no = self.expression(0, next_depth)?;
                    Expr::If(Box::new(left), Box::new(yes), Box::new(no))
                }
                Token::Op(op) if precedence(op) > min => {
                    self.next()?;
                    let right = self.expression(precedence(op), next_depth)?;
                    Expr::Binary(op, Box::new(left), Box::new(right))
                }
                _ => break,
            };
        }
        Ok(left)
    }
}

fn precedence(op: Op) -> u8 {
    match op {
        Op::Coalesce => 1,
        Op::Or => 2,
        Op::And => 3,
        Op::Equal | Op::NotEqual => 4,
        Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual => 5,
        Op::Add | Op::Subtract => 6,
        Op::Multiply | Op::Divide | Op::Modulo => 7,
        Op::Not => 0,
    }
}

pub fn parse(source: &str) -> Result<Expr<'_>, ExprError> {
    if source.len() > EXPRESSION_LIMIT {
        return Err(ExprError::Limit("expression length"));
    }
    let mut lexer = Lexer {
        source,
        rest: source,
        count: 0,
    };
    let token = lexer.next()?;
    let mut parser = Parser { lexer, token };
    let expression = parser.expression(0, 0)?;
    parser.expect(Token::End)?;
    Ok(expression)
}

/// Byte ranges of the literal arguments in `$('id')` calls that name `id`.
pub fn node_literals(source: &str, id: &str) -> Result<Vec<std::ops::Range<usize>>, ExprError> {
    #[derive(PartialEq)]
    enum State {
        Start,
        Name,
        Open,
        Literal,
        Comma,
    }
    let mut lexer = Lexer {
        source,
        rest: source,
        count: 0,
    };
    let mut state = State::Start;
    let mut member = false;
    let mut literal = 0..0;
    let mut found = Vec::new();
    loop {
        let start = source.len() - lexer.rest.trim_start().len();
        let token = lexer.next()?;
        let end = source.len() - lexer.rest.len();
        state = match (state, &token) {
            (_, Token::End) => return Ok(found),
            (_, Token::Ident("$")) if !member => State::Name,
            (State::Name, Token::OpenParen) => State::Open,
            (State::Open, Token::Literal(Value::String(name))) if name == id => {
                literal = start..end;
                State::Literal
            }
            (State::Literal, Token::Comma) => State::Comma,
            (State::Literal | State::Comma, Token::CloseParen) => {
                found.push(literal.clone());
                State::Start
            }
            _ => State::Start,
        };
        member = token == Token::Dot;
    }
}
