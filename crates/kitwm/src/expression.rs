//! Window event expressions.
//!
//! Hyprland-style rules need a small, safe expression language: configuration
//! supplies strings, and the compositor evaluates them against a snapshot of a
//! window. There is no code execution here, no regex engine and no allocation
//! proportional to the input beyond the expression itself.

use std::fmt;

/// A value produced by an expression.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Text.
    Text(String),
    /// Number.
    Number(f64),
    /// Boolean.
    Bool(bool),
}

impl Value {
    fn truthy(&self) -> bool {
        match self {
            Self::Text(text) => !text.is_empty(),
            Self::Number(number) => *number != 0.0,
            Self::Bool(value) => *value,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(number) => format!("{number}"),
            Self::Bool(value) => value.to_string(),
        }
    }

    fn number(&self) -> Option<f64> {
        match self {
            Self::Number(number) => Some(*number),
            Self::Text(text) => text.parse().ok(),
            Self::Bool(value) => Some(u8::from(*value).into()),
        }
    }
}

/// Properties of a window visible to expressions.
#[derive(Clone, Debug, Default)]
pub struct WindowData {
    /// Stable Kit client id.
    pub id: u64,
    /// Current title.
    pub title: String,
    /// App id for Wayland clients or class for X11 clients.
    pub class: String,
    /// App id / class at map time.
    pub initial_title: String,
    /// Title at map time.
    pub initial_class: String,
    /// Whether the window is XWayland.
    pub xwayland: bool,
    /// Content x position.
    pub x: i32,
    /// Content y position.
    pub y: i32,
    /// Content width.
    pub width: i32,
    /// Content height.
    pub height: i32,
    /// Active workspace number (1-based).
    pub workspace: u32,
    /// Output name.
    pub monitor: String,
    /// Keyboard focus.
    pub focused: bool,
    /// Floating state.
    pub floating: bool,
    /// Fullscreen state.
    pub fullscreen: bool,
    /// Maximized state.
    pub maximized: bool,
    /// Minimized state.
    pub minimized: bool,
    /// Whether a compositor titlebar is shown.
    pub titlebar: bool,
    /// Event that triggered the evaluation.
    pub event: String,
}

impl WindowData {
    fn lookup(&self, name: &str) -> Option<Value> {
        let value = match name {
            "id" => Value::Number(self.id as f64),
            "title" => Value::Text(self.title.clone()),
            "class" | "app_id" | "appid" => Value::Text(self.class.clone()),
            "initial_title" => Value::Text(self.initial_title.clone()),
            "initial_class" => Value::Text(self.initial_class.clone()),
            "xwayland" => Value::Bool(self.xwayland),
            "x" => Value::Number(f64::from(self.x)),
            "y" => Value::Number(f64::from(self.y)),
            "width" | "w" => Value::Number(f64::from(self.width)),
            "height" | "h" => Value::Number(f64::from(self.height)),
            "size" => Value::Text(format!("{}x{}", self.width, self.height)),
            "position" | "pos" => Value::Text(format!("{},{}", self.x, self.y)),
            "workspace" | "tag" => Value::Number(f64::from(self.workspace)),
            "monitor" | "output" => Value::Text(self.monitor.clone()),
            "focused" => Value::Bool(self.focused),
            "floating" => Value::Bool(self.floating),
            "fullscreen" => Value::Bool(self.fullscreen),
            "maximized" => Value::Bool(self.maximized),
            "minimized" => Value::Bool(self.minimized),
            "titlebar" => Value::Bool(self.titlebar),
            "event" => Value::Text(self.event.clone()),
            _ => return None,
        };
        Some(value)
    }
}

/// Expression error with a stable message for the configuration overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
}

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// Parses and validates an expression without a window.
pub fn validate(source: &str) -> Result<(), Error> {
    Parser::new(source)?.parse_all().map(|_| ())
}

/// Evaluates an expression against a window snapshot.
pub fn evaluate(source: &str, window: &WindowData) -> Result<bool, Error> {
    let expression = Parser::new(source)?.parse_all()?;
    Ok(expression.eval(window)?.truthy())
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Identifier(String),
    Text(String),
    Number(f64),
    True,
    False,
    And,
    Or,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    LeftParen,
    RightParen,
    Comma,
    End,
}

struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars().peekable(),
        }
    }

    fn next(&mut self) -> Result<Token, Error> {
        while self.chars.peek().is_some_and(|c| c.is_whitespace()) {
            self.chars.next();
        }
        let Some(first) = self.chars.next() else {
            return Ok(Token::End);
        };
        match first {
            '(' => Ok(Token::LeftParen),
            ')' => Ok(Token::RightParen),
            ',' => Ok(Token::Comma),
            '=' if self.chars.peek() == Some(&'=') => {
                self.chars.next();
                Ok(Token::Eq)
            }
            '!' if self.chars.peek() == Some(&'=') => {
                self.chars.next();
                Ok(Token::Ne)
            }
            '<' if self.chars.peek() == Some(&'=') => {
                self.chars.next();
                Ok(Token::Le)
            }
            '>' if self.chars.peek() == Some(&'=') => {
                self.chars.next();
                Ok(Token::Ge)
            }
            '<' => Ok(Token::Lt),
            '>' => Ok(Token::Gt),
            '\'' | '"' => {
                let quote = first;
                let mut text = String::new();
                loop {
                    match self.chars.next() {
                        Some(character) if character == quote => break,
                        Some('\\') => {
                            let escaped = self
                                .chars
                                .next()
                                .ok_or_else(|| Error::new("unterminated string escape"))?;
                            text.push(match escaped {
                                'n' => '\n',
                                't' => '\t',
                                other => other,
                            });
                        }
                        Some(character) => text.push(character),
                        None => return Err(Error::new("unterminated string literal")),
                    }
                }
                Ok(Token::Text(text))
            }
            character if character.is_ascii_digit() || character == '-' || character == '+' => {
                let mut number = String::new();
                number.push(character);
                while self
                    .chars
                    .peek()
                    .is_some_and(|c| c.is_ascii_digit() || *c == '.')
                {
                    number.push(self.chars.next().unwrap());
                }
                number
                    .parse::<f64>()
                    .map(Token::Number)
                    .map_err(|_| Error::new(format!("invalid number {number:?}")))
            }
            character if character.is_alphabetic() || character == '_' => {
                let mut identifier = String::new();
                identifier.push(character);
                while self
                    .chars
                    .peek()
                    .is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                {
                    identifier.push(self.chars.next().unwrap());
                }
                Ok(match identifier.to_ascii_lowercase().as_str() {
                    "and" => Token::And,
                    "or" => Token::Or,
                    "not" => Token::Not,
                    "true" => Token::True,
                    "false" => Token::False,
                    _ => Token::Identifier(identifier),
                })
            }
            other => Err(Error::new(format!("unexpected character {other:?}"))),
        }
    }
}

struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token,
}

enum Expression {
    Literal(Value),
    Variable(String),
    Call(String, Vec<Expression>),
    Compare(Box<Expression>, Token, Box<Expression>),
    And(Box<Expression>, Box<Expression>),
    Or(Box<Expression>, Box<Expression>),
    Not(Box<Expression>),
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Result<Self, Error> {
        let mut lexer = Lexer::new(source);
        let current = lexer.next()?;
        Ok(Self { lexer, current })
    }

    fn advance(&mut self) -> Result<Token, Error> {
        let next = self.lexer.next()?;
        Ok(std::mem::replace(&mut self.current, next))
    }

    fn parse_all(mut self) -> Result<Expression, Error> {
        let expression = self.parse_or()?;
        if self.current != Token::End {
            return Err(Error::new(format!(
                "unexpected token at end of expression: {:?}",
                self.current
            )));
        }
        Ok(expression)
    }

    fn parse_or(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_and()?;
        while self.current == Token::Or {
            self.advance()?;
            let right = self.parse_and()?;
            expression = Expression::Or(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    fn parse_and(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_not()?;
        while self.current == Token::And {
            self.advance()?;
            let right = self.parse_not()?;
            expression = Expression::And(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    fn parse_not(&mut self) -> Result<Expression, Error> {
        if self.current == Token::Not {
            self.advance()?;
            return Ok(Expression::Not(Box::new(self.parse_not()?)));
        }
        self.parse_compare()
    }

    fn parse_compare(&mut self) -> Result<Expression, Error> {
        let left = self.parse_primary()?;
        let operator = match self.current {
            Token::Eq | Token::Ne | Token::Lt | Token::Le | Token::Gt | Token::Ge => {
                self.advance()?
            }
            _ => return Ok(left),
        };
        let right = self.parse_primary()?;
        Ok(Expression::Compare(
            Box::new(left),
            operator,
            Box::new(right),
        ))
    }

    fn parse_primary(&mut self) -> Result<Expression, Error> {
        match self.advance()? {
            Token::LeftParen => {
                let expression = self.parse_or()?;
                if self.current != Token::RightParen {
                    return Err(Error::new("expected `)`"));
                }
                self.advance()?;
                Ok(expression)
            }
            Token::Text(text) => Ok(Expression::Literal(Value::Text(text))),
            Token::Number(number) => Ok(Expression::Literal(Value::Number(number))),
            Token::True => Ok(Expression::Literal(Value::Bool(true))),
            Token::False => Ok(Expression::Literal(Value::Bool(false))),
            Token::Identifier(name) => {
                if self.current == Token::LeftParen {
                    self.advance()?;
                    let mut arguments = Vec::new();
                    if self.current != Token::RightParen {
                        loop {
                            arguments.push(self.parse_or()?);
                            match self.current {
                                Token::Comma => {
                                    self.advance()?;
                                }
                                Token::RightParen => break,
                                _ => return Err(Error::new("expected `,` or `)`")),
                            }
                        }
                    }
                    self.advance()?;
                    Ok(Expression::Call(name.to_ascii_lowercase(), arguments))
                } else {
                    Ok(Expression::Variable(name.to_ascii_lowercase()))
                }
            }
            other => Err(Error::new(format!("unexpected token {other:?}"))),
        }
    }
}

impl Expression {
    fn eval(&self, window: &WindowData) -> Result<Value, Error> {
        match self {
            Self::Literal(value) => Ok(value.clone()),
            Self::Variable(name) => window
                .lookup(name)
                .ok_or_else(|| Error::new(format!("unknown window property {name:?}"))),
            Self::Not(expression) => Ok(Value::Bool(!expression.eval(window)?.truthy())),
            Self::And(left, right) => Ok(Value::Bool(
                left.eval(window)?.truthy() && right.eval(window)?.truthy(),
            )),
            Self::Or(left, right) => Ok(Value::Bool(
                left.eval(window)?.truthy() || right.eval(window)?.truthy(),
            )),
            Self::Compare(left, operator, right) => {
                let left = left.eval(window)?;
                let right = right.eval(window)?;
                Ok(Value::Bool(compare(&left, operator, &right)))
            }
            Self::Call(name, arguments) => {
                let values: Vec<Value> = arguments
                    .iter()
                    .map(|argument| argument.eval(window))
                    .collect::<Result<_, _>>()?;
                call(name, &values)
            }
        }
    }
}

fn compare(left: &Value, operator: &Token, right: &Value) -> bool {
    let ordering = match (left.number(), right.number()) {
        (Some(left), Some(right)) => left.partial_cmp(&right),
        _ => Some(left.text().cmp(&right.text())),
    };
    match operator {
        Token::Eq => left == right,
        Token::Ne => left != right,
        Token::Lt => ordering.is_some_and(|ordering| ordering.is_lt()),
        Token::Le => ordering.is_some_and(|ordering| ordering.is_lt() || ordering.is_eq()),
        Token::Gt => ordering.is_some_and(|ordering| ordering.is_gt()),
        Token::Ge => ordering.is_some_and(|ordering| ordering.is_gt() || ordering.is_eq()),
        _ => false,
    }
}

fn call(name: &str, arguments: &[Value]) -> Result<Value, Error> {
    let expect = |count: usize| {
        if arguments.len() == count {
            Ok(())
        } else {
            Err(Error::new(format!(
                "{name} expects {count} arguments, got {}",
                arguments.len()
            )))
        }
    };
    match name {
        "contains" => {
            expect(2)?;
            Ok(Value::Bool(
                arguments[0].text().contains(&arguments[1].text()),
            ))
        }
        "starts_with" => {
            expect(2)?;
            Ok(Value::Bool(
                arguments[0].text().starts_with(&arguments[1].text()),
            ))
        }
        "ends_with" => {
            expect(2)?;
            Ok(Value::Bool(
                arguments[0].text().ends_with(&arguments[1].text()),
            ))
        }
        "matches" => {
            expect(2)?;
            Ok(Value::Bool(glob_match(
                &arguments[1].text(),
                &arguments[0].text(),
            )))
        }
        "in" => {
            if arguments.len() < 2 {
                return Err(Error::new("in expects at least 2 arguments"));
            }
            let needle = &arguments[0];
            Ok(Value::Bool(arguments[1..].iter().any(|value| {
                value == needle || value.text() == needle.text()
            })))
        }
        "lower" => {
            expect(1)?;
            Ok(Value::Text(arguments[0].text().to_ascii_lowercase()))
        }
        "upper" => {
            expect(1)?;
            Ok(Value::Text(arguments[0].text().to_ascii_uppercase()))
        }
        "len" => {
            expect(1)?;
            Ok(Value::Number(arguments[0].text().chars().count() as f64))
        }
        other => Err(Error::new(format!("unknown function {other:?}"))),
    }
}

/// Glob matching with `*` and `?`. No regex backtracking or allocation.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            mark = t;
        } else if let Some(star_position) = star {
            p = star_position + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window() -> WindowData {
        WindowData {
            id: 7,
            title: "Picture-in-Picture".into(),
            class: "firefox".into(),
            initial_title: "Firefox".into(),
            initial_class: "firefox".into(),
            xwayland: false,
            x: 20,
            y: 30,
            width: 800,
            height: 600,
            workspace: 2,
            monitor: "eDP-1".into(),
            focused: true,
            floating: true,
            fullscreen: false,
            maximized: false,
            minimized: false,
            titlebar: true,
            event: "open".into(),
        }
    }

    #[test]
    fn comparisons_and_boolean_precedence() {
        let window = window();
        assert!(evaluate("class == 'firefox' and width > 700", &window).unwrap());
        assert!(evaluate("width < 700 or class == 'firefox'", &window).unwrap());
        assert!(!evaluate("not (width > 700)", &window).unwrap());
        assert!(evaluate("focused and floating and not maximized", &window).unwrap());
    }

    #[test]
    fn functions_cover_titles_and_globs() {
        let window = window();
        assert!(evaluate("contains(title, 'Picture')", &window).unwrap());
        assert!(evaluate("starts_with(title, 'Picture')", &window).unwrap());
        assert!(evaluate("ends_with(title, 'Picture')", &window).unwrap());
        assert!(evaluate("matches(title, 'Picture*')", &window).unwrap());
        assert!(evaluate("in(workspace, 1, 2, 3)", &window).unwrap());
        assert!(!evaluate("in(workspace, 4, 5)", &window).unwrap());
    }

    #[test]
    fn numbers_compare_numerically_not_lexically() {
        let window = window();
        assert!(evaluate("width > 90", &window).unwrap());
        assert!(!evaluate("width < 90", &window).unwrap());
        assert!(evaluate("x == 20", &window).unwrap());
    }

    #[test]
    fn unknown_properties_and_functions_are_errors() {
        let window = window();
        assert!(evaluate("bogus == 1", &window).is_err());
        assert!(evaluate("frobnicate(title)", &window).is_err());
        assert!(evaluate("class ==", &window).is_err());
        assert!(validate("class == 'x'").is_ok());
    }

    #[test]
    fn glob_matching_handles_stars_and_question_marks() {
        assert!(glob_match("Picture*", "Picture-in-Picture"));
        assert!(glob_match("*fire*", "firefox"));
        assert!(glob_match("f?refox", "firefox"));
        assert!(!glob_match("f?refox", "firefoxes"));
        assert!(glob_match("*", ""));
    }

    #[test]
    fn case_insensitive_helpers() {
        let window = window();
        assert!(evaluate("lower(class) == 'firefox'", &window).unwrap());
        assert!(evaluate("len(class) == 7", &window).unwrap());
    }
}
