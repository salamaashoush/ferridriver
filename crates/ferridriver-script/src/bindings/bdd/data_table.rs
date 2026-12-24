//! Cucumber's `DataTable`.

use rquickjs::class::{Class, Trace};
use rquickjs::{Ctx, JsLifetime, Object, Value};

use crate::bindings::convert::throw_named;

/// A cucumber data table, passed to steps as the trailing argument.
#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "DataTable")]
pub struct DataTableJs {
  #[qjs(skip_trace)]
  pub(super) rows: Vec<Vec<String>>,
}

#[rquickjs::methods]
impl DataTableJs {
  /// `new DataTable(rows)`, as cucumber-js builds one from a raw table.
  #[qjs(constructor)]
  #[must_use]
  pub fn new(rows: Vec<Vec<String>>) -> Self {
    Self { rows }
  }

  /// Every row including the header.
  #[qjs(rename = "raw")]
  #[must_use]
  pub fn raw(&self) -> Vec<Vec<String>> {
    self.rows.clone()
  }

  /// All rows except the header.
  #[qjs(rename = "rows")]
  #[must_use]
  pub fn data_rows(&self) -> Vec<Vec<String>> {
    self.rows.iter().skip(1).cloned().collect()
  }

  /// One object per data row keyed by the header row.
  ///
  /// # Errors
  ///
  /// When the table cannot be converted to a JS value.
  #[qjs(rename = "hashes")]
  pub fn hashes<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    let arr = rquickjs::Array::new(ctx.clone())?;
    let Some(header) = self.rows.first() else {
      return Ok(arr.into_value());
    };
    for (idx, row) in self.rows.iter().skip(1).enumerate() {
      let obj = Object::new(ctx.clone())?;
      for (k, v) in header.iter().zip(row.iter()) {
        obj.set(k.as_str(), v.as_str())?;
      }
      arr.set(idx, obj)?;
    }
    Ok(arr.into_value())
  }

  /// First column as keys, second as values.
  ///
  /// # Errors
  ///
  /// When any row does not have exactly 2 columns, or constructing the JS
  /// object fails.
  #[qjs(rename = "rowsHash")]
  pub fn rows_hash<'js>(
    &self,
    #[expect(
      clippy::needless_pass_by_value,
      reason = "rquickjs hands a method its `Ctx` by value"
    )]
    ctx: Ctx<'js>,
  ) -> rquickjs::Result<Value<'js>> {
    let obj = Object::new(ctx.clone())?;
    for (idx, row) in self.rows.iter().enumerate() {
      if row.len() != 2 {
        return Err(throw_named(
          &ctx,
          "Error",
          format!(
            "rowsHash can only be called on a data table where all rows have exactly 2 columns (row {} has {} columns)",
            idx + 1,
            row.len()
          ),
        ));
      }
      obj.set(row[0].as_str(), row[1].as_str())?;
    }
    Ok(obj.into_value())
  }

  /// Rows and columns swapped.
  ///
  /// # Errors
  ///
  /// When the `DataTable` instance cannot be created.
  #[qjs(rename = "transpose")]
  pub fn transpose<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Class<'js, DataTableJs>> {
    let cols = self.rows.iter().map(Vec::len).max().unwrap_or(0);
    let rows = (0..cols)
      .map(|c| {
        self
          .rows
          .iter()
          .map(|r| r.get(c).cloned().unwrap_or_default())
          .collect()
      })
      .collect();
    Class::instance(ctx, DataTableJs { rows })
  }
}
