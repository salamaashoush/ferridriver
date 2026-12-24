//! A failure points at the line of the test that raised it, whichever way
//! the error got there.

use ferridriver_test::prelude::*;

fn parse(text: &str) -> std::result::Result<u32, std::num::ParseIntError> {
  text.parse()
}

/// The line of this file `failure` names.
fn line_of(failure: &TestFailure) -> Option<u32> {
  let (_, position) = failure.stack.as_deref()?.split_once("error_lines.rs:")?;
  position.split(':').next()?.parse().ok()
}

#[test]
fn a_converted_error_names_the_line_of_its_question_mark() {
  let converted = || -> ferridriver_test::Result<u32> {
    let value = parse("not a number")?;
    Ok(value)
  };
  assert_eq!(line_of(&converted().unwrap_err()), Some(line!() - 3));

  let browser = || -> ferridriver_test::Result<()> {
    let gone: std::result::Result<(), FerriError> = Err(FerriError::backend("gone"));
    gone?;
    Ok(())
  };
  assert_eq!(line_of(&browser().unwrap_err()), Some(line!() - 3));
}

#[test]
fn context_and_msg_name_the_line_that_calls_them() {
  let on_error = parse("x").context("cart total").unwrap_err();
  assert_eq!(line_of(&on_error), Some(line!() - 1));
  let lazily = parse("x").with_context(|| "cart total").unwrap_err();
  assert_eq!(line_of(&lazily), Some(line!() - 1));
  let missing = None::<u32>.context("no rows").unwrap_err();
  assert_eq!(line_of(&missing), Some(line!() - 1));
  let lazily_missing = None::<u32>.with_context(|| "no rows").unwrap_err();
  assert_eq!(line_of(&lazily_missing), Some(line!() - 1));
  let built = TestFailure::msg("empty cart");
  assert_eq!(line_of(&built), Some(line!() - 1));
}

#[test]
fn a_constructor_passed_along_names_no_line_rather_than_a_wrong_one() {
  let failure = parse("x").map_err(TestFailure::msg).unwrap_err();
  assert_eq!(failure.stack, None);
}

#[test]
fn an_error_already_located_keeps_its_line() {
  let failed = TestFailure::msg("first");
  let line = line!() - 1;
  let passed_on = Err::<(), _>(failed).context("second").unwrap_err();
  assert_eq!(passed_on.message, "second: first");
  assert_eq!(line_of(&passed_on), Some(line));
}

#[tokio::test]
async fn an_error_from_an_awaited_call_names_the_test() {
  let body = async {
    tokio::fs::read("no such file").await?;
    ferridriver_test::Result::Ok(())
  };
  let line = line!() - 3;
  assert_eq!(line_of(&body.await.unwrap_err()), Some(line));
}
