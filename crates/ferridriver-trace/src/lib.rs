//! Playwright trace archives, outside the browser: read one back into a
//! model ([`model`]), score deterministic locator healing candidates ([`heal`]),
//! rewrite a trace without the secrets it recorded ([`redact`]), and print a
//! selector the way a script would have written it ([`locator_generator`]).

pub mod heal;
pub mod locator_generator;
pub mod model;
pub mod redact;
