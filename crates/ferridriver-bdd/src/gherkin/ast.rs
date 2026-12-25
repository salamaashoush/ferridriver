//! What a feature file says, in the shape Cucumber Messages give it: a value
//! of these types serializes to the message.

use serde::{Serialize, Serializer};

/// Names one node of a run: the file it is in, by its place in the run, and
/// its place in the file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Id {
  pub document: u32,
  pub node: u32,
}

impl std::fmt::Display for Id {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    if self.document == 0 {
      write!(f, "{}", self.node)
    } else {
      write!(f, "{}.{}", self.document, self.node)
    }
  }
}

impl Serialize for Id {
  fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(self)
  }
}

/// Hands out the ids of one file.
#[derive(Debug, Clone, Default)]
pub struct Ids(Id);

impl Ids {
  /// Those of the file that is `document` in the run.
  #[must_use]
  pub fn of(document: u32) -> Self {
    Self(Id { document, node: 0 })
  }

  pub fn take(&mut self) -> Id {
    let id = self.0;
    self.0.node += 1;
    id
  }
}

/// Counted from 1, columns in characters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Location {
  pub line: usize,
  pub column: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Document {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub feature: Option<Feature>,
  pub comments: Vec<Comment>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Comment {
  pub location: Location,
  /// The whole line, its indent included.
  pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tag {
  pub location: Location,
  /// With its `@`.
  pub name: String,
  pub id: Id,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Feature {
  pub location: Location,
  pub tags: Vec<Tag>,
  pub language: String,
  /// Empty in Markdown that begins with none.
  #[serde(skip_serializing_if = "String::is_empty")]
  pub keyword: String,
  pub name: String,
  pub description: String,
  pub children: Vec<Child>,
}

/// What a feature holds, or a rule, which holds no other rule.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Child {
  Background(Background),
  Scenario(Scenario),
  Rule(Rule),
}

#[derive(Debug, Clone, Serialize)]
pub struct Rule {
  pub location: Location,
  pub tags: Vec<Tag>,
  pub keyword: String,
  pub name: String,
  pub description: String,
  pub children: Vec<Child>,
  pub id: Id,
}

#[derive(Debug, Clone, Serialize)]
pub struct Background {
  pub location: Location,
  pub keyword: String,
  pub name: String,
  pub description: String,
  pub steps: Vec<Step>,
  pub id: Id,
}

/// A scenario, or with `examples` an outline.
#[derive(Debug, Clone, Serialize)]
pub struct Scenario {
  pub location: Location,
  pub tags: Vec<Tag>,
  pub keyword: String,
  pub name: String,
  pub description: String,
  pub steps: Vec<Step>,
  pub examples: Vec<Examples>,
  pub id: Id,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Examples {
  pub location: Location,
  pub tags: Vec<Tag>,
  pub keyword: String,
  pub name: String,
  pub description: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub table_header: Option<TableRow>,
  pub table_body: Vec<TableRow>,
  pub id: Id,
}

/// What kind of step a keyword begins, whatever its language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum KeywordType {
  /// More than one, as `*` does.
  Unknown,
  Context,
  Action,
  Outcome,
  /// The kind of the step before it.
  Conjunction,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
  pub location: Location,
  /// With the space after it, in a language that has one.
  pub keyword: String,
  pub keyword_type: KeywordType,
  pub text: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub doc_string: Option<DocString>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub data_table: Option<DataTable>,
  pub id: Id,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocString {
  pub location: Location,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub media_type: Option<String>,
  pub content: String,
  pub delimiter: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DataTable {
  pub location: Location,
  pub rows: Vec<TableRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableRow {
  pub location: Location,
  pub cells: Vec<TableCell>,
  pub id: Id,
}

impl TableRow {
  /// Its cells, in order.
  pub fn values(&self) -> impl Iterator<Item = &str> {
    self.cells.iter().map(|cell| cell.value.as_str())
  }
}

#[derive(Debug, Clone, Serialize)]
pub struct TableCell {
  pub location: Location,
  pub value: String,
}
