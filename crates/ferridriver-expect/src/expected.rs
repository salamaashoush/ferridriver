//! What a text matcher compares with: Playwright's
//! `string | RegExp | (string | RegExp)[]`.

use crate::value::StringOrRegex;

/// One text for one element, or a list with an entry per element.
#[derive(Debug, Clone)]
pub enum TextOrList {
  One(StringOrRegex),
  List(Vec<StringOrRegex>),
}

/// An entry per element, or per selected option.
#[derive(Debug, Clone)]
pub struct TextList(pub(crate) Vec<StringOrRegex>);

/// The classes one element carries, or a list with an entry per element.
/// Class names only: Playwright takes no pattern here.
#[derive(Debug, Clone)]
pub enum ClassOrList {
  One(String),
  List(Vec<String>),
}

macro_rules! from_one {
  ($target:ty: $($source:ty),+) => {
    $(impl From<$source> for $target {
      fn from(value: $source) -> Self {
        Self::One(value.into())
      }
    })+
  };
}

from_one!(TextOrList: &str, String, &String, regex::Regex, &regex::Regex, StringOrRegex);
from_one!(ClassOrList: &str, String, &String);

macro_rules! from_lists {
  ($target:ident($item:ident: $($bound:tt)+) = $build:expr) => {
    impl<$item: $($bound)+> From<Vec<$item>> for $target {
      fn from(values: Vec<$item>) -> Self {
        $build(values.into_iter().map(Into::into).collect())
      }
    }
    impl<$item: $($bound)+, const N: usize> From<[$item; N]> for $target {
      fn from(values: [$item; N]) -> Self {
        $build(values.into_iter().map(Into::into).collect())
      }
    }
    impl<$item: $($bound)+ + Clone> From<&[$item]> for $target {
      fn from(values: &[$item]) -> Self {
        $build(values.iter().cloned().map(Into::into).collect())
      }
    }
    impl<$item: $($bound)+ + Clone> From<&Vec<$item>> for $target {
      fn from(values: &Vec<$item>) -> Self {
        Self::from(values.as_slice())
      }
    }
    impl<$item: $($bound)+ + Clone, const N: usize> From<&[$item; N]> for $target {
      fn from(values: &[$item; N]) -> Self {
        Self::from(values.as_slice())
      }
    }
  };
}

from_lists!(TextOrList(T: Into<StringOrRegex>) = Self::List);
from_lists!(TextList(T: Into<StringOrRegex>) = Self);
from_lists!(ClassOrList(T: Into<String>) = Self::List);

#[cfg(test)]
mod tests {
  use super::*;

  fn texts(expected: impl Into<TextOrList>) -> Result<Vec<String>, String> {
    match expected.into() {
      TextOrList::One(text) => Err(text.to_string()),
      TextOrList::List(texts) => Ok(texts.iter().map(ToString::to_string).collect()),
    }
  }

  #[test]
  fn a_list_in_any_form_expects_an_entry_per_element() {
    let owned = vec!["a".to_string(), "b".to_string()];
    let expected = texts(["a", "b"]);
    assert!(expected.is_ok());
    assert_eq!(texts(&owned), expected);
    assert_eq!(texts(owned.as_slice()), expected);
    assert_eq!(TextList::from(&["a", "b"]).0.len(), 2);
    assert_eq!(texts(owned), expected);
  }

  #[test]
  fn a_single_text_or_pattern_expects_one_element() {
    let owned = "a".to_string();
    assert!(texts("a").is_err());
    assert_eq!(texts(&owned), texts("a"));
    assert_eq!(texts(owned), texts("a"));
    assert!(texts(regex::Regex::new("a+").unwrap()).is_err());
  }
}
