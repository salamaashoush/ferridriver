//! Runs the grammar over the lines of a file and builds what it describes,
//! after `Parser.ts` and `AstBuilder.ts`.

use std::collections::VecDeque;

use super::ast::{
  Background, Child, Comment, DataTable, DocString, Document, Examples, Feature, Ids, Location, Rule, Scenario, Step,
  TableCell, TableRow, Tag,
};
use super::grammar::{Do, Kind, Node, STATES};
use super::line::{Line, Token, is_space};
use super::matcher::Matcher;
use super::{ParseError, Problem};

/// More than these are not looked for.
const MOST_PROBLEMS: usize = 10;

/// A part of the file that is being read.
struct Part<'a> {
  node: Node,
  content: Vec<Content<'a>>,
}

enum Content<'a> {
  Token(Kind, Token<'a>),
  Tags(Vec<Tag>),
  Description(String),
  Rows(Vec<TableRow>),
  DocString(DocString),
  DataTable(DataTable),
  Step(Step),
  Examples(Examples),
  /// The line of a scenario or of examples, for the part that has its tags.
  Scenario(Scenario),
  Child(Child),
  /// The keyword, the name and the description of a feature or a rule.
  Header(Header),
  Feature(Feature),
}

struct Header {
  location: Location,
  tags: Vec<Tag>,
  keyword: String,
  name: String,
  description: String,
}

pub(super) struct Parser<'a> {
  lines: Vec<&'a str>,
  read: usize,
  queue: VecDeque<Token<'a>>,
  matcher: Matcher<'a>,
  parts: Vec<Part<'a>>,
  comments: Vec<Comment>,
  problems: Vec<Problem>,
  ids: Ids,
}

impl<'a> Parser<'a> {
  pub(super) fn new(source: &'a str, matcher: Matcher<'a>, ids: Ids) -> Self {
    let mut lines: Vec<&str> = source
      .split('\n')
      .map(|line| line.strip_suffix('\r').unwrap_or(line))
      .collect();
    if lines.last().is_some_and(|last| last.chars().all(is_space)) {
      lines.pop();
    }
    Self {
      lines,
      read: 0,
      queue: VecDeque::new(),
      matcher,
      parts: Vec::new(),
      comments: Vec::new(),
      problems: Vec::new(),
      ids,
    }
  }

  pub(super) fn run(mut self) -> Result<(Document, Ids), ParseError> {
    self.start(Node::GherkinDocument);
    let mut state = 0;
    loop {
      let token = self.next_token();
      let ended = token.line.is_none();
      state = self.step(state, token);
      if ended || self.problems.len() > MOST_PROBLEMS {
        break;
      }
    }
    if !self.problems.is_empty() {
      return Err(ParseError {
        problems: self.problems,
      });
    }
    let feature = self.parts.pop().and_then(|document| {
      document.content.into_iter().find_map(|content| match content {
        Content::Feature(feature) => Some(feature),
        _ => None,
      })
    });
    let document = Document {
      feature,
      comments: self.comments,
    };
    Ok((document, self.ids))
  }

  fn next_token(&mut self) -> Token<'a> {
    if let Some(token) = self.queue.pop_front() {
      return token;
    }
    let line = self.lines.get(self.read).map(|text| Line::new(text));
    self.read += 1;
    Token::new(line, self.read)
  }

  fn step(&mut self, state: usize, mut token: Token<'a>) -> usize {
    for go in STATES[state].moves {
      if !self.is(&mut token, go.kind) || go.ahead.is_some_and(|kind| !self.comes(kind)) {
        continue;
      }
      let mut token = Some(token);
      for action in go.steps {
        match action {
          Do::Start(node) => self.start(*node),
          Do::End => self.end(),
          Do::Build => self.build(go.kind, token.take()),
        }
      }
      return go.to;
    }
    self.report(Problem::unexpected(&token, STATES[state].expected));
    state
  }

  fn is(&mut self, token: &mut Token<'a>, kind: Kind) -> bool {
    self.matcher.is(token, kind).unwrap_or_else(|problem| {
      self.report(problem);
      false
    })
  }

  /// Whether the next line that is no tag and no comment is of `kind`.
  fn comes(&mut self, kind: Kind) -> bool {
    let mut read = Vec::new();
    let found = loop {
      let mut token = self.next_token();
      let found = self.is(&mut token, kind);
      let passes = !found
        && [Kind::Empty, Kind::Comment, Kind::TagLine]
          .into_iter()
          .any(|kind| self.is(&mut token, kind));
      read.push(token);
      if !passes {
        break found;
      }
    };
    self.queue.extend(read);
    found
  }

  fn report(&mut self, problem: Problem) {
    if !self.problems.contains(&problem) {
      self.problems.push(problem);
    }
  }

  // ---- What the lines make up ----

  fn start(&mut self, node: Node) {
    self.parts.push(Part {
      node,
      content: Vec::new(),
    });
  }

  fn build(&mut self, kind: Kind, token: Option<Token<'a>>) {
    let Some(token) = token else { return };
    match kind {
      // In Markdown it is the line under the head of a table.
      Kind::Comment if !token.text.is_empty() => self.comments.push(Comment {
        location: token.location,
        text: token.text.into_owned(),
      }),
      Kind::Comment | Kind::Empty | Kind::Eof | Kind::Language => {},
      _ => self.add(Content::Token(kind, token)),
    }
  }

  fn add(&mut self, content: Content<'a>) {
    if let Some(part) = self.parts.last_mut() {
      part.content.push(content);
    }
  }

  fn end(&mut self) {
    let Some(part) = self.parts.pop() else { return };
    match self.finish(part) {
      Ok(Some(content)) => self.add(content),
      Ok(None) => {},
      Err(problem) => self.report(problem),
    }
  }

  fn finish(&mut self, part: Part<'a>) -> Result<Option<Content<'a>>, Problem> {
    let mut read = Read::of(part.content);
    Ok(match part.node {
      Node::GherkinDocument => None,
      Node::Tags => Some(Content::Tags(tags(read.tokens))),
      Node::Description => Some(Content::Description(description(&read.tokens))),
      Node::ExamplesTable => Some(Content::Rows(self.rows(read.tokens)?)),
      Node::DataTable => {
        let rows = self.rows(read.tokens)?;
        let location = rows.first().map_or_default(|row| row.location);
        Some(Content::DataTable(DataTable { location, rows }))
      },
      Node::DocString => doc_string(read.tokens).map(Content::DocString),
      Node::Step => read.line().map(|line| {
        Content::Step(Step {
          location: line.location,
          keyword: line.keyword.to_string(),
          keyword_type: line.keyword_type,
          text: line.text.into_owned(),
          doc_string: read.doc_string,
          data_table: read.data_table,
          id: self.ids.take(),
        })
      }),
      Node::Background => read.line().map(|line| {
        Content::Child(Child::Background(Background {
          location: line.location,
          keyword: line.keyword.to_string(),
          name: line.text.into_owned(),
          description: read.description,
          steps: read.steps,
          id: self.ids.take(),
        }))
      }),
      // Its tags are one part up, and its id comes after theirs.
      Node::Scenario => read.line().map(|line| {
        Content::Scenario(Scenario {
          location: line.location,
          tags: Vec::new(),
          keyword: line.keyword.to_string(),
          name: line.text.into_owned(),
          description: read.description,
          steps: read.steps,
          examples: read.examples,
          id: super::Id::default(),
        })
      }),
      Node::ScenarioDefinition => read.scenario.map(|mut scenario| {
        scenario.tags = self.numbered(read.tags);
        scenario.id = self.ids.take();
        Content::Child(Child::Scenario(scenario))
      }),
      Node::Examples => read.line().map(|line| {
        let mut rows = read.rows.into_iter();
        Content::Examples(Examples {
          location: line.location,
          tags: Vec::new(),
          keyword: line.keyword.to_string(),
          name: line.text.into_owned(),
          description: read.description,
          table_header: rows.next(),
          table_body: rows.collect(),
          id: super::Id::default(),
        })
      }),
      Node::ExamplesDefinition => read.examples.pop().map(|mut examples| {
        examples.tags = self.numbered(read.tags);
        examples.id = self.ids.take();
        Content::Examples(examples)
      }),
      Node::FeatureHeader | Node::RuleHeader => read.line().map(|line| {
        Content::Header(Header {
          location: line.location,
          tags: read.tags,
          keyword: line.keyword.to_string(),
          name: line.text.into_owned(),
          description: read.description,
        })
      }),
      Node::Rule => read.header.map(|header| {
        Content::Child(Child::Rule(Rule {
          location: header.location,
          tags: self.numbered(header.tags),
          keyword: header.keyword,
          name: header.name,
          description: header.description,
          children: read.children,
          id: self.ids.take(),
        }))
      }),
      Node::Feature => read.header.map(|header| {
        Content::Feature(Feature {
          location: header.location,
          tags: self.numbered(header.tags),
          language: self.matcher.dialect.code.to_string(),
          keyword: header.keyword,
          name: header.name,
          description: header.description,
          children: read.children,
        })
      }),
    })
  }

  /// Give the tags of a part their ids, which come after those within it.
  fn numbered(&mut self, mut tags: Vec<Tag>) -> Vec<Tag> {
    for tag in &mut tags {
      tag.id = self.ids.take();
    }
    tags
  }

  fn rows(&mut self, tokens: Vec<(Kind, Token<'_>)>) -> Result<Vec<TableRow>, Problem> {
    let rows: Vec<TableRow> = tokens
      .into_iter()
      .map(|(_, token)| {
        let line = token.location.line;
        let cell = |item: super::line::Item| TableCell {
          location: Location {
            line,
            column: item.column,
          },
          value: item.text,
        };
        TableRow {
          location: token.location,
          cells: token.items.into_iter().map(cell).collect(),
          id: self.ids.take(),
        }
      })
      .collect();
    let width = rows.first().map_or(0, |row| row.cells.len());
    match rows.iter().find(|row| row.cells.len() != width) {
      Some(row) => Err(Problem::at("inconsistent cell count within the table", row.location)),
      None => Ok(rows),
    }
  }
}

fn tags(tokens: Vec<(Kind, Token<'_>)>) -> Vec<Tag> {
  let of_line = |(_, token): (Kind, Token<'_>)| {
    let line = token.location.line;
    token.items.into_iter().map(move |item| Tag {
      location: Location {
        line,
        column: item.column,
      },
      name: item.text,
      id: super::Id::default(),
    })
  };
  tokens.into_iter().flat_map(of_line).collect()
}

/// The content of a part, by what it is.
#[derive(Default)]
struct Read<'a> {
  tokens: Vec<(Kind, Token<'a>)>,
  tags: Vec<Tag>,
  description: String,
  rows: Vec<TableRow>,
  doc_string: Option<DocString>,
  data_table: Option<DataTable>,
  steps: Vec<Step>,
  examples: Vec<Examples>,
  scenario: Option<Scenario>,
  children: Vec<Child>,
  header: Option<Header>,
}

impl<'a> Read<'a> {
  fn of(content: Vec<Content<'a>>) -> Self {
    let mut read = Self::default();
    for content in content {
      match content {
        Content::Token(kind, token) => read.tokens.push((kind, token)),
        Content::Tags(tags) => read.tags = tags,
        Content::Description(text) => read.description = text,
        Content::Rows(rows) => read.rows = rows,
        Content::DocString(doc_string) => read.doc_string = Some(doc_string),
        Content::DataTable(data_table) => read.data_table = Some(data_table),
        Content::Step(step) => read.steps.push(step),
        Content::Examples(examples) => read.examples.push(examples),
        Content::Scenario(scenario) => read.scenario = Some(scenario),
        Content::Child(child) => read.children.push(child),
        Content::Header(header) => read.header = Some(header),
        Content::Feature(_) => {},
      }
    }
    read
  }

  /// The line with the keyword.
  fn line(&mut self) -> Option<Token<'a>> {
    self.tokens.pop().map(|(_, token)| token)
  }
}

/// The lines of a description, without the empty ones at its end.
fn description(tokens: &[(Kind, Token<'_>)]) -> String {
  let is_empty = |token: &Token<'_>| token.line.is_none_or(|line| line.is_empty());
  let written = tokens
    .iter()
    .rposition(|(_, token)| !is_empty(token))
    .map_or(0, |at| at + 1);
  let lines: Vec<&str> = tokens[..written].iter().map(|(_, token)| &*token.text).collect();
  lines.join("\n")
}

fn doc_string(tokens: Vec<(Kind, Token<'_>)>) -> Option<DocString> {
  let mut tokens = tokens.into_iter();
  let (_, fence) = tokens.next()?;
  let lines: Vec<_> = tokens
    .filter(|(kind, _)| *kind == Kind::Other)
    .map(|(_, token)| token.text)
    .collect();
  Some(DocString {
    location: fence.location,
    media_type: (!fence.text.is_empty()).then(|| fence.text.into_owned()),
    content: lines.join("\n"),
    delimiter: fence.keyword.to_string(),
  })
}
