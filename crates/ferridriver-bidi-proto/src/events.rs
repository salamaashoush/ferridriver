//! What the browser and its pages tell of.

use crate::{Event, browsing_context, input, log, network, script};

/// An event by its name, with what it says.
#[derive(Debug, Clone)]
pub enum BidiEvent {
  BrowsingContextContextCreated(browsing_context::ContextCreatedParameters),
  BrowsingContextContextDestroyed(browsing_context::BaseInfo),
  BrowsingContextNavigationStarted(browsing_context::BaseNavigationInfo),
  BrowsingContextFragmentNavigated(browsing_context::BaseNavigationInfo),
  BrowsingContextHistoryUpdated(browsing_context::HistoryUpdatedParameters),
  BrowsingContextDomContentLoaded(browsing_context::BaseNavigationInfo),
  BrowsingContextLoad(browsing_context::BaseNavigationInfo),
  BrowsingContextDownloadWillBegin(browsing_context::DownloadWillBeginParams),
  BrowsingContextDownloadEnd(browsing_context::DownloadEndParams),
  BrowsingContextNavigationAborted(browsing_context::BaseNavigationInfo),
  BrowsingContextNavigationCommitted(browsing_context::BaseNavigationInfo),
  BrowsingContextNavigationFailed(browsing_context::BaseNavigationInfo),
  BrowsingContextUserPromptClosed(browsing_context::UserPromptClosedParameters),
  BrowsingContextUserPromptOpened(browsing_context::UserPromptOpenedParameters),
  NetworkAuthRequired(network::AuthRequiredParameters),
  NetworkBeforeRequestSent(network::BeforeRequestSentParameters),
  NetworkFetchError(network::FetchErrorParameters),
  NetworkResponseCompleted(network::ResponseCompletedParameters),
  NetworkResponseStarted(network::ResponseStartedParameters),
  ScriptMessage(script::MessageParameters),
  ScriptRealmCreated(script::RealmInfo),
  ScriptRealmDestroyed(script::RealmDestroyedParameters),
  LogEntryAdded(log::Entry),
  InputFileDialogOpened(input::FileDialogInfo),
}

impl Event for BidiEvent {
  fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error> {
    Ok(Some(match method {
      "browsingContext.contextCreated" => Self::BrowsingContextContextCreated(serde_json::from_slice(params)?),
      "browsingContext.contextDestroyed" => Self::BrowsingContextContextDestroyed(serde_json::from_slice(params)?),
      "browsingContext.navigationStarted" => Self::BrowsingContextNavigationStarted(serde_json::from_slice(params)?),
      "browsingContext.fragmentNavigated" => Self::BrowsingContextFragmentNavigated(serde_json::from_slice(params)?),
      "browsingContext.historyUpdated" => Self::BrowsingContextHistoryUpdated(serde_json::from_slice(params)?),
      "browsingContext.domContentLoaded" => Self::BrowsingContextDomContentLoaded(serde_json::from_slice(params)?),
      "browsingContext.load" => Self::BrowsingContextLoad(serde_json::from_slice(params)?),
      "browsingContext.downloadWillBegin" => Self::BrowsingContextDownloadWillBegin(serde_json::from_slice(params)?),
      "browsingContext.downloadEnd" => Self::BrowsingContextDownloadEnd(serde_json::from_slice(params)?),
      "browsingContext.navigationAborted" => Self::BrowsingContextNavigationAborted(serde_json::from_slice(params)?),
      "browsingContext.navigationCommitted" => {
        Self::BrowsingContextNavigationCommitted(serde_json::from_slice(params)?)
      },
      "browsingContext.navigationFailed" => Self::BrowsingContextNavigationFailed(serde_json::from_slice(params)?),
      "browsingContext.userPromptClosed" => Self::BrowsingContextUserPromptClosed(serde_json::from_slice(params)?),
      "browsingContext.userPromptOpened" => Self::BrowsingContextUserPromptOpened(serde_json::from_slice(params)?),
      "network.authRequired" => Self::NetworkAuthRequired(serde_json::from_slice(params)?),
      "network.beforeRequestSent" => Self::NetworkBeforeRequestSent(serde_json::from_slice(params)?),
      "network.fetchError" => Self::NetworkFetchError(serde_json::from_slice(params)?),
      "network.responseCompleted" => Self::NetworkResponseCompleted(serde_json::from_slice(params)?),
      "network.responseStarted" => Self::NetworkResponseStarted(serde_json::from_slice(params)?),
      "script.message" => Self::ScriptMessage(serde_json::from_slice(params)?),
      "script.realmCreated" => Self::ScriptRealmCreated(serde_json::from_slice(params)?),
      "script.realmDestroyed" => Self::ScriptRealmDestroyed(serde_json::from_slice(params)?),
      "log.entryAdded" => Self::LogEntryAdded(serde_json::from_slice(params)?),
      "input.fileDialogOpened" => Self::InputFileDialogOpened(serde_json::from_slice(params)?),
      _ => return Ok(None),
    }))
  }
}
