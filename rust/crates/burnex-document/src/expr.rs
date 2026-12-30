//! Выражения условий (`if`, `until`): обращения к полям, сравнения, `and`, `or`,
//! `not` и скобки.

use burnex_base::Fault;
use serde::Serialize;
use serde_json::Value;

use crate::{Found, lookup};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BinaryOperator {
    #[serde(rename = "and")]
    And,
    #[serde(rename = "or")]
    Or,
    #[serde(rename = "==")]
    Eq,
    #[serde(rename = "!=")]
    Ne,
    #[serde(rename = "<")]
    Lt,
    #[serde(rename = "<=")]
    Le,
    #[serde(rename = ">")]
    Gt,
    #[serde(rename = ">=")]
    Ge,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Literal {
    Text(String),
    #[serde(serialize_with = "whole_or_fraction")]
    Number(f64),
    Bool(bool),
}

/// Целое число пишется целым, как в JSON из JavaScript.
fn whole_or_fraction<S: serde::Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if value.fract() == 0.0 && value.abs() < 9e15 { serializer.serialize_i64(*value as i64) } else { serializer.serialize_f64(*value) }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Expr {
    Literal { value: Literal },
    Ref { path: Vec<String> },
    Not { operand: Box<Expr> },
    Binary { op: BinaryOperator, left: Box<Expr>, right: Box<Expr> },
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Text(String),
    Number(f64),
    Op(&'static str),
    Eof,
}

/// Пробел так, как его понимает `\s` в JavaScript.
fn is_space(symbol: char) -> bool {
    symbol.is_whitespace() || symbol == '\u{feff}'
}

fn tokenize(source: &str, at: Option<&str>) -> Result<Vec<Token>, Fault> {
    let fail = |message: String| Fault::new(format!("{message} в выражении: {source}")).at(at);
    let symbols: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < symbols.len() {
        let symbol = symbols[index];
        if is_space(symbol) {
            index += 1;
        } else if symbol == '"' || symbol == '\'' {
            let Some(length) = symbols[index + 1..].iter().position(|other| *other == symbol) else {
                return Err(fail("Незакрытая строка".to_string()));
            };
            tokens.push(Token::Text(symbols[index + 1..index + 1 + length].iter().collect()));
            index += length + 2;
        } else if symbol.is_ascii_digit() {
            let mut end = index;
            while end < symbols.len() && symbols[end].is_ascii_digit() {
                end += 1;
            }
            if symbols.get(end) == Some(&'.') && symbols.get(end + 1).is_some_and(char::is_ascii_digit) {
                end += 1;
                while end < symbols.len() && symbols[end].is_ascii_digit() {
                    end += 1;
                }
            }
            tokens.push(Token::Number(symbols[index..end].iter().collect::<String>().parse().unwrap_or(f64::NAN)));
            index = end;
        } else if symbol.is_ascii_alphabetic() || symbol == '_' {
            let mut end = index;
            while end < symbols.len() && (symbols[end].is_ascii_alphanumeric() || symbols[end] == '_' || symbols[end] == '.') {
                end += 1;
            }
            tokens.push(Token::Ident(symbols[index..end].iter().collect()));
            index = end;
        } else if matches!(symbol, '(' | ')' | '=' | '!' | '<' | '>') {
            let two = match (symbol, symbols.get(index + 1)) {
                ('=', Some('=')) => Some("=="),
                ('!', Some('=')) => Some("!="),
                ('<', Some('=')) => Some("<="),
                ('>', Some('=')) => Some(">="),
                _ => None,
            };
            if let Some(two) = two {
                tokens.push(Token::Op(two));
                index += 2;
                continue;
            }
            tokens.push(Token::Op(match symbol {
                '(' => "(",
                ')' => ")",
                '<' => "<",
                '>' => ">",
                _ => return Err(fail(format!("Недопустимый оператор {symbol}"))),
            }));
            index += 1;
        } else {
            return Err(fail(format!("Недопустимый символ {symbol}")));
        }
    }
    tokens.push(Token::Eof);
    Ok(tokens)
}

struct Parser<'a> {
    tokens: Vec<Token>,
    position: usize,
    source: &'a str,
    at: Option<&'a str>,
}

impl Parser<'_> {
    fn fail(&self, message: &str) -> Fault {
        Fault::new(format!("{message} в выражении: {}", self.source)).at(self.at).hint("Допустимы обращения к полям, сравнения, and, or, not и скобки")
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.position.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) -> Token {
        let token = self.peek().clone();
        self.position += 1;
        token
    }

    fn keyword(&self, word: &str) -> bool {
        matches!(self.peek(), Token::Ident(value) if value == word)
    }

    fn primary(&mut self) -> Result<Expr, Fault> {
        match self.advance() {
            Token::Op("(") => {
                let inner = self.or()?;
                if self.advance() != Token::Op(")") {
                    return Err(self.fail("Ожидалась закрывающая скобка"));
                }
                Ok(inner)
            }
            Token::Text(value) => Ok(Expr::Literal { value: Literal::Text(value) }),
            Token::Number(value) => Ok(Expr::Literal { value: Literal::Number(value) }),
            Token::Ident(value) => Ok(match value.as_str() {
                "true" => Expr::Literal { value: Literal::Bool(true) },
                "false" => Expr::Literal { value: Literal::Bool(false) },
                path => Expr::Ref { path: path.split('.').map(str::to_string).collect() },
            }),
            _ => Err(self.fail("Неожиданный конец выражения")),
        }
    }

    fn not(&mut self) -> Result<Expr, Fault> {
        if self.keyword("not") {
            self.advance();
            return Ok(Expr::Not { operand: Box::new(self.not()?) });
        }
        self.primary()
    }

    fn comparison(&mut self) -> Result<Expr, Fault> {
        let left = self.not()?;
        let op = match self.peek() {
            Token::Op("==") => BinaryOperator::Eq,
            Token::Op("!=") => BinaryOperator::Ne,
            Token::Op("<") => BinaryOperator::Lt,
            Token::Op("<=") => BinaryOperator::Le,
            Token::Op(">") => BinaryOperator::Gt,
            Token::Op(">=") => BinaryOperator::Ge,
            _ => return Ok(left),
        };
        self.advance();
        Ok(Expr::Binary { op, left: Box::new(left), right: Box::new(self.not()?) })
    }

    fn and(&mut self) -> Result<Expr, Fault> {
        let mut left = self.comparison()?;
        while self.keyword("and") {
            self.advance();
            left = Expr::Binary { op: BinaryOperator::And, left: Box::new(left), right: Box::new(self.comparison()?) };
        }
        Ok(left)
    }

    fn or(&mut self) -> Result<Expr, Fault> {
        let mut left = self.and()?;
        while self.keyword("or") {
            self.advance();
            left = Expr::Binary { op: BinaryOperator::Or, left: Box::new(left), right: Box::new(self.and()?) };
        }
        Ok(left)
    }
}

pub fn parse_expression(source: &str, at: Option<&str>) -> Result<Expr, Fault> {
    let mut parser = Parser { tokens: tokenize(source, at)?, position: 0, source, at };
    let result = parser.or()?;
    if *parser.peek() != Token::Eof {
        return Err(parser.fail("Лишние символы после выражения"));
    }
    Ok(result)
}

/// Пути, к которым выражение обращается, в порядке появления.
pub fn references(expr: &Expr) -> Vec<&[String]> {
    match expr {
        Expr::Ref { path } => vec![path],
        Expr::Not { operand } => references(operand),
        Expr::Binary { left, right, .. } => references(left).into_iter().chain(references(right)).collect(),
        Expr::Literal { .. } => Vec::new(),
    }
}

/// Значение во время вычисления. Объект сравнивается по тождеству, как в
/// JavaScript: равен только самому себе, то есть тому же месту области.
#[derive(Clone, Copy)]
enum Operand<'a> {
    Undefined,
    Bool(bool),
    Number(f64),
    Text(&'a str),
    Node(&'a Value),
}

fn operand(value: &Value) -> Operand<'_> {
    match value {
        Value::Bool(flag) => Operand::Bool(*flag),
        Value::Number(number) => Operand::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => Operand::Text(text),
        other => Operand::Node(other),
    }
}

fn truthy(value: Operand) -> bool {
    match value {
        Operand::Undefined | Operand::Node(Value::Null) => false,
        Operand::Bool(flag) => flag,
        Operand::Number(number) => number != 0.0 && !number.is_nan(),
        Operand::Text(text) => !text.is_empty(),
        Operand::Node(Value::Array(items)) => !items.is_empty(),
        Operand::Node(_) => true,
    }
}

fn equals(left: Operand, right: Operand) -> bool {
    match (left, right) {
        (Operand::Undefined, Operand::Undefined) => true,
        (Operand::Bool(a), Operand::Bool(b)) => a == b,
        (Operand::Number(a), Operand::Number(b)) => a == b,
        (Operand::Text(a), Operand::Text(b)) => a == b,
        (Operand::Node(Value::Null), Operand::Node(Value::Null)) => true,
        // Списки сравниваются поэлементно.
        (Operand::Node(Value::Array(a)), Operand::Node(Value::Array(b))) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equals(operand(a), operand(b))),
        (Operand::Node(a), Operand::Node(b)) => std::ptr::eq(a, b),
        _ => false,
    }
}

fn value_of<'a>(expr: &'a Expr, scope: &'a Value) -> Operand<'a> {
    match expr {
        Expr::Literal { value: Literal::Text(text) } => Operand::Text(text),
        Expr::Literal { value: Literal::Number(number) } => Operand::Number(*number),
        Expr::Literal { value: Literal::Bool(flag) } => Operand::Bool(*flag),
        Expr::Ref { path } => match lookup(scope, path) {
            Some(Found::Value(value)) => operand(value),
            Some(Found::Length(length)) => Operand::Number(length as f64),
            None => Operand::Undefined,
        },
        Expr::Not { operand } => Operand::Bool(!truthy(value_of(operand, scope))),
        Expr::Binary { op, left, right } => {
            let (left, right) = (value_of(left, scope), value_of(right, scope));
            Operand::Bool(match op {
                BinaryOperator::And => truthy(left) && truthy(right),
                BinaryOperator::Or => truthy(left) || truthy(right),
                BinaryOperator::Eq => equals(left, right),
                BinaryOperator::Ne => !equals(left, right),
                // Порядок определён только для чисел.
                _ => match (left, right) {
                    (Operand::Number(a), Operand::Number(b)) => match op {
                        BinaryOperator::Lt => a < b,
                        BinaryOperator::Le => a <= b,
                        BinaryOperator::Gt => a > b,
                        _ => a >= b,
                    },
                    _ => false,
                },
            })
        }
    }
}

/// Истинно ли выражение в области значений.
pub fn evaluate(expr: &Expr, scope: &Value) -> bool {
    truthy(value_of(expr, scope))
}
