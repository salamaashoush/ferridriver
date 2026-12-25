//! The syntax of Cucumber Expressions, after Cucumber's own
//! `CucumberExpressionTokenizer.ts` and `CucumberExpressionParser.ts`, whose
//! test data `tests/expressions.rs` holds this to.

/// Something wrong with an expression, told as Cucumber tells it.
pub(super) struct Problem {
  start: usize,
  end: usize,
  message: String,
  solution: String,
}

impl Problem {
  pub(super) fn new((start, end): (usize, usize), message: impl Into<String>, solution: impl Into<String>) -> Self {
    Self {
      start,
      end,
      message: message.into(),
      solution: solution.into(),
    }
  }

  /// The message, with the place in `expression` pointed at.
  pub(super) fn point_at(&self, expression: &str) -> String {
    let mut pointer = " ".repeat(self.start) + "^";
    if self.start + 1 < self.end {
      pointer += &"-".repeat(self.end - self.start - 2);
      pointer.push('^');
    }
    format!(
      "This Cucumber Expression has a problem at column {}:\n\n{expression}\n{pointer}\n{}.\n{}",
      self.start + 1,
      self.message,
      self.solution
    )
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
  Text,
  Space,
  OptionalStart,
  OptionalEnd,
  ParameterStart,
  ParameterEnd,
  Slash,
}

impl Kind {
  const fn of(c: char) -> Self {
    match c {
      ' ' => Self::Space,
      '(' => Self::OptionalStart,
      ')' => Self::OptionalEnd,
      '{' => Self::ParameterStart,
      '}' => Self::ParameterEnd,
      '/' => Self::Slash,
      _ => Self::Text,
    }
  }
}

/// Part of the expression, `start` and `end` in characters.
struct Token {
  kind: Kind,
  text: String,
  start: usize,
  end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
  Text(String),
  Optional(Vec<Node>),
  /// What is on each side of a `/`.
  Alternation(Vec<(Vec<Node>, Span)>),
  /// The name of its type.
  Parameter(String),
}

pub(super) type Span = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Node {
  pub(super) part: Part,
  pub(super) span: Span,
}

fn tokens(expression: &str) -> Result<Vec<Token>, Problem> {
  let mut tokens: Vec<Token> = Vec::new();
  let mut chars = expression.chars().enumerate();
  while let Some((start, c)) = chars.next() {
    let (kind, c, end) = if c == '\\' {
      match chars.next() {
        Some((at, escaped)) if escaped == '\\' || escaped == ' ' || Kind::of(escaped) != Kind::Text => {
          (Kind::Text, escaped, at + 1)
        },
        Some((at, _)) => {
          return Err(Problem::new(
            (at, at + 1),
            "Only the characters '{', '}', '(', ')', '\\', '/' and whitespace can be escaped",
            "If you did mean to use an '\\' you can use '\\\\' to escape it",
          ));
        },
        None => {
          return Err(Problem::new(
            (start, start + 1),
            "The end of line can not be escaped",
            "You can use '\\\\' to escape the '\\'",
          ));
        },
      }
    } else {
      (Kind::of(c), c, start + 1)
    };
    match tokens.last_mut() {
      Some(last) if last.kind == kind && matches!(kind, Kind::Text | Kind::Space) => {
        last.text.push(c);
        last.end = end;
      },
      _ => tokens.push(Token {
        kind,
        text: c.to_string(),
        start,
        end,
      }),
    }
  }
  Ok(tokens)
}

struct Parser {
  tokens: Vec<Token>,
  at: usize,
}

/// What `expression` is made of.
pub(super) fn parse(expression: &str) -> Result<Vec<Node>, Problem> {
  let mut parser = Parser {
    tokens: tokens(expression)?,
    at: 0,
  };
  let mut nodes = Vec::new();
  while parser.at < parser.tokens.len() {
    let node = match parser.alternation()? {
      Some(alternation) => alternation,
      None => parser.node(false)?,
    };
    nodes.push(node);
  }
  Ok(nodes)
}

impl Parser {
  fn kind(&self) -> Option<Kind> {
    self.tokens.get(self.at).map(|token| token.kind)
  }

  fn text(&mut self) -> Node {
    let token = &self.tokens[self.at];
    self.at += 1;
    Node {
      part: Part::Text(token.text.clone()),
      span: (token.start, token.end),
    }
  }

  /// An optional, a parameter or text. A `/` is text only where it is read as
  /// a separator.
  fn node(&mut self, separates: bool) -> Result<Node, Problem> {
    match self.tokens[self.at].kind {
      Kind::OptionalStart => self.optional(),
      Kind::ParameterStart => self.parameter(),
      Kind::Slash if !separates => {
        let token = &self.tokens[self.at];
        Err(Problem::new(
          (token.start, token.end),
          "An alternation can not be used inside an optional",
          "If you did not mean to use an alternation you can use '\\/' to escape the '/'. Otherwise rephrase your \
           expression or consider using a regular expression instead.",
        ))
      },
      _ => Ok(self.text()),
    }
  }

  fn optional(&mut self) -> Result<Node, Problem> {
    let open = self.at;
    self.at += 1;
    let mut nodes = Vec::new();
    while self.kind().is_some_and(|kind| kind != Kind::OptionalEnd) {
      nodes.push(self.node(false)?);
    }
    let span = self.closed(open, '(', ')', "optional text")?;
    Ok(Node {
      part: Part::Optional(nodes),
      span,
    })
  }

  fn parameter(&mut self) -> Result<Node, Problem> {
    let open = self.at;
    self.at += 1;
    let mut name = String::new();
    while let Some(token) = self.tokens.get(self.at) {
      match token.kind {
        Kind::ParameterEnd => break,
        Kind::Text | Kind::Space => name += &token.text,
        _ => {
          return Err(Problem::new(
            (token.start, token.end),
            "Parameter names may not contain '{', '}', '(', ')', '\\' or '/'",
            "Did you mean to use a regular expression?",
          ));
        },
      }
      self.at += 1;
    }
    let span = self.closed(open, '{', '}', "a parameter")?;
    Ok(Node {
      part: Part::Parameter(name),
      span,
    })
  }

  /// Read the token that ends what `open` began.
  fn closed(&mut self, open: usize, begin: char, end: char, purpose: &str) -> Result<Span, Problem> {
    let open = &self.tokens[open];
    let Some(close) = self.tokens.get(self.at) else {
      return Err(Problem::new(
        (open.start, open.end),
        format!("The '{begin}' does not have a matching '{end}'"),
        format!("If you did not intend to use {purpose} you can use '\\{begin}' to escape the {purpose}"),
      ));
    };
    self.at += 1;
    Ok((open.start, close.end))
  }

  /// Alternatives up to the next space or parameter, if a `/` is among them.
  fn alternation(&mut self) -> Result<Option<Node>, Problem> {
    let first = self.at;
    let before = first.checked_sub(1).map(|at| self.tokens[at].kind);
    if !matches!(before, None | Some(Kind::Space | Kind::ParameterEnd)) {
      return Ok(None);
    }
    let start = self.tokens[first].start;
    let mut alternatives = vec![(Vec::new(), (start, start))];
    while let Some(token) = self.tokens.get(self.at) {
      match token.kind {
        Kind::Space | Kind::ParameterStart => break,
        Kind::Slash => {
          if let Some((_, span)) = alternatives.last_mut() {
            span.1 = token.start;
          }
          alternatives.push((Vec::new(), (token.end, token.end)));
          self.at += 1;
        },
        _ => {
          let node = self.node(true)?;
          if let Some((nodes, span)) = alternatives.last_mut() {
            span.1 = node.span.1;
            nodes.push(node);
          }
        },
      }
    }
    if alternatives.len() == 1 {
      self.at = first;
      return Ok(None);
    }
    let end = self.tokens[self.at - 1].end;
    Ok(Some(Node {
      part: Part::Alternation(alternatives),
      span: (start, end),
    }))
  }
}
