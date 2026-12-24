//! The scopes a test is declared in, linked innermost to outermost: what a
//! hook applies to and which tests run together both follow from them.

use std::sync::Arc;

use super::{HookFn, SuiteHookFn, SuiteMode};

/// How long a worker keeps a scope it entered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScopeLifetime {
  /// Until the worker's next test is outside it.
  #[default]
  Tests,
  /// Until the worker is done.
  Worker,
}

/// A hook around each test of a scope.
#[derive(Clone)]
pub struct EachHook {
  pub call: HookFn,
  /// Whether the runner reports it as a step. A host whose hooks report
  /// themselves says no.
  pub reported: bool,
}

impl From<HookFn> for EachHook {
  fn from(call: HookFn) -> Self {
    Self { call, reported: true }
  }
}

/// The hooks one scope declares, in the order they are written.
#[derive(Clone, Default)]
pub struct Hooks {
  /// Run before the first test of the scope a worker runs.
  pub before_all: Vec<SuiteHookFn>,
  /// Run after the last test of the scope a worker runs.
  pub after_all: Vec<SuiteHookFn>,
  /// Run before each test.
  pub before_each: Vec<EachHook>,
  /// Run after each test, however it ended.
  pub after_each: Vec<EachHook>,
}

impl Hooks {
  fn has_all(&self) -> bool {
    !self.before_all.is_empty() || !self.after_all.is_empty()
  }
}

/// A file, a `describe`, a module or a feature.
#[derive(Clone, Default)]
pub struct SuiteScope {
  /// Tells the scopes of one file apart.
  pub key: String,
  /// What reports call it: a describe path joined with ` > `, a module
  /// path. Empty for a whole file.
  pub label: String,
  /// The mode it declares, `None` to follow the scope around it.
  pub mode: Option<SuiteMode>,
  pub hooks: Hooks,
  pub lifetime: ScopeLifetime,
  pub parent: Option<Arc<SuiteScope>>,
}

impl SuiteScope {
  /// The scope and those around it, outermost first.
  #[must_use]
  pub fn chain(&self) -> Vec<&Self> {
    let mut chain: Vec<&Self> = std::iter::successors(Some(self), |scope| scope.parent.as_deref()).collect();
    chain.reverse();
    chain
  }

  /// [`Self::chain`], for a caller that keeps the scopes.
  #[must_use]
  pub fn chain_of(scope: &Arc<Self>) -> Vec<Arc<Self>> {
    let around = std::iter::successors(Some(scope), |scope| scope.parent.as_ref());
    let mut chain: Vec<Arc<Self>> = around.cloned().collect();
    chain.reverse();
    chain
  }

  /// Whether `key` names this scope or one around it.
  #[must_use]
  pub fn is_within(&self, key: &str) -> bool {
    self.chain().iter().any(|scope| scope.key == key)
  }

  /// The mode in force: the closest declared one, else the project's.
  #[must_use]
  pub fn mode(&self, fully_parallel: bool) -> SuiteMode {
    let declared = self.chain().into_iter().rev().find_map(|scope| scope.mode);
    declared.unwrap_or(if fully_parallel {
      SuiteMode::Parallel
    } else {
      SuiteMode::Ordered
    })
  }

  /// The outermost serial scope, whose tests stand or fall together.
  #[must_use]
  pub fn serial(&self) -> Option<&Self> {
    let chain = self.chain();
    chain.into_iter().find(|scope| scope.mode == Some(SuiteMode::Serial))
  }

  /// Which tests of its file a test runs with, as Playwright's
  /// `createTestGroups` decides (`runner/testGroups.ts`).
  #[must_use]
  pub fn grouping(&self, fully_parallel: bool) -> Grouping<'_> {
    let chain = self.chain();
    let declares = |scope: &&Self, mode| scope.mode == Some(mode);
    if !fully_parallel && !chain.iter().any(|scope| declares(scope, SuiteMode::Parallel)) {
      return Grouping::File;
    }
    let in_order = chain
      .iter()
      .find(|scope| declares(scope, SuiteMode::Serial) || declares(scope, SuiteMode::Ordered));
    match in_order {
      Some(scope) => Grouping::Scope(scope),
      None
        if chain
          .iter()
          .any(|scope| scope.lifetime == ScopeLifetime::Tests && scope.hooks.has_all()) =>
      {
        Grouping::SharedHooks
      },
      None => Grouping::Alone,
    }
  }
}

/// See [`SuiteScope::grouping`].
#[derive(Clone, Copy)]
pub enum Grouping<'a> {
  /// With every test of the file that is not parallel.
  File,
  /// With the tests of this scope.
  Scope(&'a SuiteScope),
  /// With as many others as spreads the file over the workers, so that its
  /// `beforeAll` runs no more often than it has to.
  SharedHooks,
  Alone,
}
