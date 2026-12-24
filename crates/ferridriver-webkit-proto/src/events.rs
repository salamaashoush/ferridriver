//! What the browser and its pages tell of.

use crate::{Event, console, dialog, network, page, playwright, runtime, screencast, target, worker};

/// An event by its name, with what it says.
#[derive(Debug, Clone)]
pub enum WebKitEvent {
  ConsoleMessageAdded(console::MessageAddedEvent),
  ConsoleMessageRepeatCountUpdated(console::MessageRepeatCountUpdatedEvent),
  DialogJavascriptDialogOpening(dialog::JavascriptDialogOpeningEvent),
  DialogJavascriptDialogClosed,
  NetworkRequestWillBeSent(Box<network::RequestWillBeSentEvent>),
  NetworkResponseReceived(Box<network::ResponseReceivedEvent>),
  NetworkLoadingFinished(network::LoadingFinishedEvent),
  NetworkLoadingFailed(network::LoadingFailedEvent),
  NetworkRequestIntercepted(network::RequestInterceptedEvent),
  NetworkWebSocketWillSendHandshakeRequest(network::WebSocketWillSendHandshakeRequestEvent),
  NetworkWebSocketHandshakeResponseReceived(network::WebSocketHandshakeResponseReceivedEvent),
  NetworkWebSocketCreated(network::WebSocketCreatedEvent),
  NetworkWebSocketClosed(network::WebSocketClosedEvent),
  NetworkWebSocketFrameReceived(network::WebSocketFrameReceivedEvent),
  NetworkWebSocketFrameError(network::WebSocketFrameErrorEvent),
  NetworkWebSocketFrameSent(network::WebSocketFrameSentEvent),
  PageDomContentEventFired(page::DomContentEventFiredEvent),
  PageLoadEventFired(page::LoadEventFiredEvent),
  PageFrameNavigated(page::FrameNavigatedEvent),
  PageFrameAttached(page::FrameAttachedEvent),
  PageFrameDetached(page::FrameDetachedEvent),
  PageNavigatedWithinDocument(page::NavigatedWithinDocumentEvent),
  PageWillCheckNavigationPolicy(page::WillCheckNavigationPolicyEvent),
  PageDidCheckNavigationPolicy(page::DidCheckNavigationPolicyEvent),
  PageFileChooserOpened(page::FileChooserOpenedEvent),
  PlaywrightPageProxyCreated(playwright::PageProxyCreatedEvent),
  PlaywrightPageProxyDestroyed(playwright::PageProxyDestroyedEvent),
  PlaywrightProvisionalLoadFailed(playwright::ProvisionalLoadFailedEvent),
  PlaywrightDownloadCreated(playwright::DownloadCreatedEvent),
  PlaywrightDownloadFilenameSuggested(playwright::DownloadFilenameSuggestedEvent),
  PlaywrightDownloadFinished(playwright::DownloadFinishedEvent),
  RuntimeExecutionContextCreated(runtime::ExecutionContextCreatedEvent),
  RuntimeBindingCalled(runtime::BindingCalledEvent),
  ScreencastScreencastFrame(screencast::ScreencastFrameEvent),
  TargetTargetCreated(target::TargetCreatedEvent),
  TargetTargetDestroyed(target::TargetDestroyedEvent),
  TargetDidCommitProvisionalTarget(target::DidCommitProvisionalTargetEvent),
  TargetDispatchMessageFromTarget(target::DispatchMessageFromTargetEvent),
  WorkerWorkerCreated(worker::WorkerCreatedEvent),
  WorkerWorkerTerminated(worker::WorkerTerminatedEvent),
  WorkerDispatchMessageFromWorker(worker::DispatchMessageFromWorkerEvent),
}

impl Event for WebKitEvent {
  fn parse(method: &str, params: &[u8]) -> Result<Option<Self>, serde_json::Error> {
    Ok(Some(match method {
      "Console.messageAdded" => Self::ConsoleMessageAdded(serde_json::from_slice(params)?),
      "Console.messageRepeatCountUpdated" => Self::ConsoleMessageRepeatCountUpdated(serde_json::from_slice(params)?),
      "Dialog.javascriptDialogOpening" => Self::DialogJavascriptDialogOpening(serde_json::from_slice(params)?),
      "Dialog.javascriptDialogClosed" => Self::DialogJavascriptDialogClosed,
      "Network.requestWillBeSent" => Self::NetworkRequestWillBeSent(serde_json::from_slice(params)?),
      "Network.responseReceived" => Self::NetworkResponseReceived(serde_json::from_slice(params)?),
      "Network.loadingFinished" => Self::NetworkLoadingFinished(serde_json::from_slice(params)?),
      "Network.loadingFailed" => Self::NetworkLoadingFailed(serde_json::from_slice(params)?),
      "Network.requestIntercepted" => Self::NetworkRequestIntercepted(serde_json::from_slice(params)?),
      "Network.webSocketWillSendHandshakeRequest" => {
        Self::NetworkWebSocketWillSendHandshakeRequest(serde_json::from_slice(params)?)
      },
      "Network.webSocketHandshakeResponseReceived" => {
        Self::NetworkWebSocketHandshakeResponseReceived(serde_json::from_slice(params)?)
      },
      "Network.webSocketCreated" => Self::NetworkWebSocketCreated(serde_json::from_slice(params)?),
      "Network.webSocketClosed" => Self::NetworkWebSocketClosed(serde_json::from_slice(params)?),
      "Network.webSocketFrameReceived" => Self::NetworkWebSocketFrameReceived(serde_json::from_slice(params)?),
      "Network.webSocketFrameError" => Self::NetworkWebSocketFrameError(serde_json::from_slice(params)?),
      "Network.webSocketFrameSent" => Self::NetworkWebSocketFrameSent(serde_json::from_slice(params)?),
      "Page.domContentEventFired" => Self::PageDomContentEventFired(serde_json::from_slice(params)?),
      "Page.loadEventFired" => Self::PageLoadEventFired(serde_json::from_slice(params)?),
      "Page.frameNavigated" => Self::PageFrameNavigated(serde_json::from_slice(params)?),
      "Page.frameAttached" => Self::PageFrameAttached(serde_json::from_slice(params)?),
      "Page.frameDetached" => Self::PageFrameDetached(serde_json::from_slice(params)?),
      "Page.navigatedWithinDocument" => Self::PageNavigatedWithinDocument(serde_json::from_slice(params)?),
      "Page.willCheckNavigationPolicy" => Self::PageWillCheckNavigationPolicy(serde_json::from_slice(params)?),
      "Page.didCheckNavigationPolicy" => Self::PageDidCheckNavigationPolicy(serde_json::from_slice(params)?),
      "Page.fileChooserOpened" => Self::PageFileChooserOpened(serde_json::from_slice(params)?),
      "Playwright.pageProxyCreated" => Self::PlaywrightPageProxyCreated(serde_json::from_slice(params)?),
      "Playwright.pageProxyDestroyed" => Self::PlaywrightPageProxyDestroyed(serde_json::from_slice(params)?),
      "Playwright.provisionalLoadFailed" => Self::PlaywrightProvisionalLoadFailed(serde_json::from_slice(params)?),
      "Playwright.downloadCreated" => Self::PlaywrightDownloadCreated(serde_json::from_slice(params)?),
      "Playwright.downloadFilenameSuggested" => {
        Self::PlaywrightDownloadFilenameSuggested(serde_json::from_slice(params)?)
      },
      "Playwright.downloadFinished" => Self::PlaywrightDownloadFinished(serde_json::from_slice(params)?),
      "Runtime.executionContextCreated" => Self::RuntimeExecutionContextCreated(serde_json::from_slice(params)?),
      "Runtime.bindingCalled" => Self::RuntimeBindingCalled(serde_json::from_slice(params)?),
      "Screencast.screencastFrame" => Self::ScreencastScreencastFrame(serde_json::from_slice(params)?),
      "Target.targetCreated" => Self::TargetTargetCreated(serde_json::from_slice(params)?),
      "Target.targetDestroyed" => Self::TargetTargetDestroyed(serde_json::from_slice(params)?),
      "Target.didCommitProvisionalTarget" => Self::TargetDidCommitProvisionalTarget(serde_json::from_slice(params)?),
      "Target.dispatchMessageFromTarget" => Self::TargetDispatchMessageFromTarget(serde_json::from_slice(params)?),
      "Worker.workerCreated" => Self::WorkerWorkerCreated(serde_json::from_slice(params)?),
      "Worker.workerTerminated" => Self::WorkerWorkerTerminated(serde_json::from_slice(params)?),
      "Worker.dispatchMessageFromWorker" => Self::WorkerDispatchMessageFromWorker(serde_json::from_slice(params)?),
      _ => return Ok(None),
    }))
  }
}
