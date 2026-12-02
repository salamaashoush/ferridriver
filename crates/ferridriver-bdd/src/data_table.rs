//! `DataTable`: a structured Gherkin data table with utility methods.

use std::ops::{Deref, DerefMut};

use rustc_hash::FxHashMap;

/// A Gherkin data table (rows of string cells) with helper methods.
#[derive(Debug, Clone)]
pub struct DataTable {
  rows: Vec<Vec<String>>,
}

impl DataTable {
  #[must_use]
  pub fn new(rows: Vec<Vec<String>>) -> Self {
    Self { rows }
  }

  #[must_use]
  pub fn raw(&self) -> &[Vec<String>] {
    &self.rows
  }

  #[must_use]
  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  #[must_use]
  pub fn len(&self) -> usize {
    self.rows.len()
  }

  /// First row as headers.
  #[must_use]
  pub fn headers(&self) -> Option<&[String]> {
    self.rows.first().map(std::vec::Vec::as_slice)
  }

  /// All rows except the header row.
  #[must_use]
  pub fn data_rows(&self) -> &[Vec<String>] {
    if self.rows.len() > 1 { &self.rows[1..] } else { &[] }
  }

  /// Alias for [`Self::data_rows`] (matches cucumber-js `DataTable.rows()`).
  #[must_use]
  pub fn rows(&self) -> &[Vec<String>] {
    self.data_rows()
  }

  /// Convert to array of header→value maps (one per data row).
  #[must_use]
  pub fn hashes(&self) -> Vec<FxHashMap<&str, &str>> {
    let Some(headers) = self.headers() else {
      return Vec::new();
    };
    self
      .data_rows()
      .iter()
      .map(|row| {
        headers
          .iter()
          .zip(row.iter())
          .map(|(h, v)| (h.as_str(), v.as_str()))
          .collect()
      })
      .collect()
  }

  /// Convert two-column table to key→value map (first col = key, second col = value).
  #[must_use]
  pub fn rows_hash(&self) -> FxHashMap<&str, &str> {
    self
      .rows
      .iter()
      .filter(|r| r.len() >= 2)
      .map(|r| (r[0].as_str(), r[1].as_str()))
      .collect()
  }

  /// Convert a strictly two-column table into an owned key→value map.
  ///
  /// # Errors
  ///
  /// When any row does not have exactly 2 columns.
  pub fn try_rows_hash(&self) -> Result<FxHashMap<String, String>, String> {
    let mut map = FxHashMap::with_capacity_and_hasher(self.rows.len(), rustc_hash::FxBuildHasher);
    for (idx, row) in self.rows.iter().enumerate() {
      if row.len() != 2 {
        return Err(format!(
          "rows_hash requires a 2-column table, but row {} has {} column(s)",
          idx + 1,
          row.len()
        ));
      }
      map.insert(row[0].clone(), row[1].clone());
    }
    Ok(map)
  }

  /// Transpose rows and columns, padding shorter (ragged) rows with empty strings.
  #[must_use]
  pub fn transpose(&self) -> DataTable {
    if self.rows.is_empty() {
      return DataTable::new(Vec::new());
    }
    let max_cols = self.rows.iter().map(std::vec::Vec::len).max().unwrap_or(0);
    let mut transposed = vec![Vec::with_capacity(self.rows.len()); max_cols];
    for row in &self.rows {
      for (col_idx, col) in transposed.iter_mut().enumerate() {
        col.push(row.get(col_idx).cloned().unwrap_or_default());
      }
    }
    DataTable::new(transposed)
  }

  /// Get a specific cell value.
  pub fn cell(&self, row: usize, col: usize) -> Option<&str> {
    self.rows.get(row).and_then(|r| r.get(col)).map(String::as_str)
  }
}

impl Deref for DataTable {
  type Target = [Vec<String>];

  fn deref(&self) -> &[Vec<String>] {
    &self.rows
  }
}

impl DerefMut for DataTable {
  fn deref_mut(&mut self) -> &mut [Vec<String>] {
    &mut self.rows
  }
}

impl From<Vec<Vec<String>>> for DataTable {
  fn from(rows: Vec<Vec<String>>) -> Self {
    Self::new(rows)
  }
}

/// Trait for converting a `DataTable` into typed rows.
pub trait FromDataTable: Sized {
  /// Build one value from a data row and the table's header row.
  ///
  /// # Errors
  ///
  /// When `row` cannot be read as `Self`.
  fn from_row(headers: &[String], row: &[String]) -> ferridriver::error::Result<Self>;
}

impl DataTable {
  /// Convert data rows to typed structs using the `FromDataTable` trait.
  ///
  /// # Errors
  ///
  /// When the table has no header row, or any data row fails `T::from_row`.
  pub fn as_type<T: FromDataTable>(&self) -> ferridriver::error::Result<Vec<T>> {
    let headers = self
      .headers()
      .ok_or_else(|| ferridriver::FerriError::invalid_argument("data-table", "table has no header row"))?;
    self.data_rows().iter().map(|row| T::from_row(headers, row)).collect()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn rows_aliases_data_rows() {
    let table = DataTable::new(vec![
      vec!["name".into(), "role".into()],
      vec!["Ada".into(), "admin".into()],
      vec!["Linus".into(), "user".into()],
    ]);
    assert_eq!(table.rows(), table.data_rows());
    assert_eq!(table.rows().len(), 2);
    assert_eq!(table.rows()[0], vec!["Ada", "admin"]);
  }

  #[test]
  fn transpose_pads_ragged_rows_cleanly() {
    let table = DataTable::new(vec![
      vec!["a".into(), "b".into(), "c".into()],
      vec!["d".into()],
      vec!["e".into(), "f".into()],
    ]);
    let t = table.transpose();
    assert_eq!(
      t.raw(),
      &[
        vec!["a".to_string(), "d".to_string(), "e".to_string()],
        vec!["b".to_string(), String::new(), "f".to_string()],
        vec!["c".to_string(), String::new(), String::new()],
      ]
    );
  }

  #[test]
  fn try_rows_hash_validates_two_columns() {
    let valid = DataTable::new(vec![
      vec!["host".into(), "localhost".into()],
      vec!["port".into(), "8080".into()],
    ]);
    let map = valid.try_rows_hash().unwrap();
    assert_eq!(map.get("host").map(String::as_str), Some("localhost"));
    assert_eq!(map.get("port").map(String::as_str), Some("8080"));

    let too_wide = DataTable::new(vec![vec!["a".into(), "b".into(), "c".into()]]);
    let err = too_wide.try_rows_hash().unwrap_err();
    assert!(err.contains("row 1") && err.contains("3 column"), "got: {err}");

    let too_narrow = DataTable::new(vec![vec!["k".into(), "v".into()], vec!["only_one".into()]]);
    let err = too_narrow.try_rows_hash().unwrap_err();
    assert!(err.contains("row 2") && err.contains("1 column"), "got: {err}");
  }
}
