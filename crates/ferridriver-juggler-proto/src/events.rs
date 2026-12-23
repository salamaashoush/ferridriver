//! What the browser and its pages tell of.

use crate::{browser, network, page, runtime};

/// An event by its name, with what it says.
#[derive(Debug, Clone)]
pub enum JugglerEvent {
  BrowserAttachedToTarget(browser::AttachedToTargetEvent),
  BrowserDetachedFromTarget(browser::DetachedFromTargetEvent),
  BrowserDownloadCreated(browser::DownloadCreatedEvent),
  BrowserDownloadFinished(browser::DownloadFinishedEvent),
  PageReady,
  PageCrashed,
  PageEventFired(page::EventFiredEvent),
  PageUncaughtError(page::UncaughtErrorEvent),
  PageFrameAttached(page::FrameAttachedEvent),
  PageFrameDetached(page::FrameDetachedEvent),
  PageNavigationStarted(page::NavigationStartedEvent),
  PageNavigationCommitted(page::NavigationCommittedEvent),
  PageNavigationAborted(page::NavigationAbortedEvent),
  PageSameDocumentNavigation(page::SameDocumentNavigationEvent),
  PageDialogOpened(page::DialogOpenedEvent),
  PageDialogClosed(page::DialogClosedEvent),
  PageBindingCalled(page::BindingCalledEvent),
  PageLinkClicked(page::LinkClickedEvent),
  PageFileChooserOpened(page::FileChooserOpenedEvent),
  PageWorkerCreated(page::WorkerCreatedEvent),
  PageWorkerDestroyed(page::WorkerDestroyedEvent),
  PageDispatchMessageFromWorker(page::DispatchMessageFromWorkerEvent),
  PageWebSocketCreated(page::WebSocketCreatedEvent),
  PageWebSocketOpened(page::WebSocketOpenedEvent),
  PageWebSocketClosed(page::WebSocketClosedEvent),
  PageWebSocketFrameSent(page::WebSocketFrameSentEvent),
  PageWebSocketFrameReceived(page::WebSocketFrameReceivedEvent),
  PageScreencastFrame(page::ScreencastFrameEvent),
  RuntimeExecutionContextCreated(runtime::ExecutionContextCreatedEvent),
  RuntimeExecutionContextDestroyed(runtime::ExecutionContextDestroyedEvent),
  RuntimeExecutionContextsCleared,
  RuntimeConsole(runtime::ConsoleEvent),
  NetworkRequestWillBeSent(network::RequestWillBeSentEvent),
  NetworkResponseReceived(network::ResponseReceivedEvent),
  NetworkRequestFinished(network::RequestFinishedEvent),
  NetworkRequestFailed(network::RequestFailedEvent),
}

impl JugglerEvent {
  /// The event a notification is. `None` for one this protocol does not
  /// have.
  ///
  /// # Errors
  /// When it does not say what the protocol has it say.
  pub fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error> {
    Ok(Some(match method {
      "Browser.attachedToTarget" => Self::BrowserAttachedToTarget(serde_json::from_slice(params)?),
      "Browser.detachedFromTarget" => Self::BrowserDetachedFromTarget(serde_json::from_slice(params)?),
      "Browser.downloadCreated" => Self::BrowserDownloadCreated(serde_json::from_slice(params)?),
      "Browser.downloadFinished" => Self::BrowserDownloadFinished(serde_json::from_slice(params)?),
      "Page.ready" => Self::PageReady,
      "Page.crashed" => Self::PageCrashed,
      "Page.eventFired" => Self::PageEventFired(serde_json::from_slice(params)?),
      "Page.uncaughtError" => Self::PageUncaughtError(serde_json::from_slice(params)?),
      "Page.frameAttached" => Self::PageFrameAttached(serde_json::from_slice(params)?),
      "Page.frameDetached" => Self::PageFrameDetached(serde_json::from_slice(params)?),
      "Page.navigationStarted" => Self::PageNavigationStarted(serde_json::from_slice(params)?),
      "Page.navigationCommitted" => Self::PageNavigationCommitted(serde_json::from_slice(params)?),
      "Page.navigationAborted" => Self::PageNavigationAborted(serde_json::from_slice(params)?),
      "Page.sameDocumentNavigation" => Self::PageSameDocumentNavigation(serde_json::from_slice(params)?),
      "Page.dialogOpened" => Self::PageDialogOpened(serde_json::from_slice(params)?),
      "Page.dialogClosed" => Self::PageDialogClosed(serde_json::from_slice(params)?),
      "Page.bindingCalled" => Self::PageBindingCalled(serde_json::from_slice(params)?),
      "Page.linkClicked" => Self::PageLinkClicked(serde_json::from_slice(params)?),
      "Page.fileChooserOpened" => Self::PageFileChooserOpened(serde_json::from_slice(params)?),
      "Page.workerCreated" => Self::PageWorkerCreated(serde_json::from_slice(params)?),
      "Page.workerDestroyed" => Self::PageWorkerDestroyed(serde_json::from_slice(params)?),
      "Page.dispatchMessageFromWorker" => Self::PageDispatchMessageFromWorker(serde_json::from_slice(params)?),
      "Page.webSocketCreated" => Self::PageWebSocketCreated(serde_json::from_slice(params)?),
      "Page.webSocketOpened" => Self::PageWebSocketOpened(serde_json::from_slice(params)?),
      "Page.webSocketClosed" => Self::PageWebSocketClosed(serde_json::from_slice(params)?),
      "Page.webSocketFrameSent" => Self::PageWebSocketFrameSent(serde_json::from_slice(params)?),
      "Page.webSocketFrameReceived" => Self::PageWebSocketFrameReceived(serde_json::from_slice(params)?),
      "Page.screencastFrame" => Self::PageScreencastFrame(serde_json::from_slice(params)?),
      "Runtime.executionContextCreated" => Self::RuntimeExecutionContextCreated(serde_json::from_slice(params)?),
      "Runtime.executionContextDestroyed" => Self::RuntimeExecutionContextDestroyed(serde_json::from_slice(params)?),
      "Runtime.executionContextsCleared" => Self::RuntimeExecutionContextsCleared,
      "Runtime.console" => Self::RuntimeConsole(serde_json::from_slice(params)?),
      "Network.requestWillBeSent" => Self::NetworkRequestWillBeSent(serde_json::from_slice(params)?),
      "Network.responseReceived" => Self::NetworkResponseReceived(serde_json::from_slice(params)?),
      "Network.requestFinished" => Self::NetworkRequestFinished(serde_json::from_slice(params)?),
      "Network.requestFailed" => Self::NetworkRequestFailed(serde_json::from_slice(params)?),
      _ => return Ok(None),
    }))
  }
}
