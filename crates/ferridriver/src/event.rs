//! The events of a page, a context, a browser, a worker and a `WebSocket`,
//! each by a name that knows what it brings:
//!
//! ```no_run
//! # use ferridriver::prelude::*;
//! # async fn example(browser: Browser, context: BrowserContext, page: Page, locator: Locator, frame: Frame) -> Result<()> {
//! use ferridriver::event;
//!
//! page.on(event::Console, |message| println!("{}", message.text()));
//! context.on(event::Page, |page| println!("opened {}", page.url()));
//! let download = page.wait_for_event(event::Download).await?;
//! let (popup, ()) = page.expect_event(event::Popup, || page.click("#open")).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Where a name is only known at run time, its text does as well, and
//! brings the whole [`PageEvent`], [`ContextEvent`] or [`BrowserEvent`].

use crate::events::{BrowserEvent, ContextEvent, PageEvent};
use crate::network::WebSocketEvent;
use crate::worker::WorkerEvent;

/// The name of an event of `E`: one of this module's, or text.
pub trait EventKey<E> {
  /// What a listener is given.
  type Payload: Send + 'static;

  /// Playwright's name of the event.
  fn name(&self) -> &str;

  /// [`Self::name`], owned.
  fn into_name(self) -> String
  where
    Self: Sized,
  {
    self.name().to_owned()
  }

  /// Takes the payload out of an event of this name.
  fn payload(event: E) -> Option<Self::Payload>;
}

impl<E: Send + 'static> EventKey<E> for &str {
  type Payload = E;

  fn name(&self) -> &str {
    self
  }

  fn payload(event: E) -> Option<E> {
    Some(event)
  }
}

impl<E: Send + 'static> EventKey<E> for String {
  type Payload = E;

  fn name(&self) -> &str {
    self
  }

  fn into_name(self) -> String {
    self
  }

  fn payload(event: E) -> Option<E> {
    Some(event)
  }
}

impl<E: Send + 'static> EventKey<E> for &String {
  type Payload = E;

  fn name(&self) -> &str {
    self
  }

  fn payload(event: E) -> Option<E> {
    Some(event)
  }
}

/// `Name = "name": Event::Variant(binding) => Payload { expression }`, one
/// line for each kind of emitter that has the event.
macro_rules! events {
  ($($(#[$doc:meta])* $key:ident = $name:literal { $($event:ident: $pattern:pat => $payload:ty = $value:expr;)+ })+) => {
    $(
      $(#[$doc])*
      #[derive(Debug, Clone, Copy)]
      pub struct $key;

      $(
        impl EventKey<$event> for $key {
          type Payload = $payload;

          fn name(&self) -> &str {
            $name
          }

          fn payload(event: $event) -> Option<$payload> {
            match event {
              $pattern => Some($value),
              _ => None,
            }
          }
        }
      )+
    )+
  };
}

events! {
  /// A page or a worker logged to its console.
  Console = "console" {
    PageEvent: PageEvent::Console(message) => crate::console_message::ConsoleMessage = message;
    ContextEvent: ContextEvent::Console(message) => crate::console_message::ConsoleMessage = message;
    WorkerEvent: WorkerEvent::Console(message) => crate::console_message::ConsoleMessage = message;
  }
  /// A page issued a request.
  Request = "request" {
    PageEvent: PageEvent::Request(request) => crate::network::Request = request;
    ContextEvent: ContextEvent::Request { request, .. } => crate::network::Request = request;
  }
  /// The status and headers of a response arrived.
  Response = "response" {
    PageEvent: PageEvent::Response(response) => crate::network::Response = response;
    ContextEvent: ContextEvent::Response { response, .. } => crate::network::Response = response;
  }
  /// A request succeeded, its body downloaded.
  RequestFinished = "requestfinished" {
    PageEvent: PageEvent::RequestFinished(request) => crate::network::Request = request;
    ContextEvent: ContextEvent::RequestFinished { request, .. } => crate::network::Request = request;
  }
  /// A request failed. An answer of 404 or 500 is not a failure.
  RequestFailed = "requestfailed" {
    PageEvent: PageEvent::RequestFailed(request) => crate::network::Request = request;
    ContextEvent: ContextEvent::RequestFailed { request, .. } => crate::network::Request = request;
  }
  /// A page opened a `WebSocket`.
  WebSocket = "websocket" {
    PageEvent: PageEvent::WebSocket(socket) => crate::network::WebSocket = socket;
  }
  /// A page sent a message through its `WebSocket`.
  FrameSent = "framesent" {
    WebSocketEvent: WebSocketEvent::FrameSent(payload) => crate::network::WebSocketPayload = payload;
  }
  /// A message arrived on a `WebSocket`.
  FrameReceived = "framereceived" {
    WebSocketEvent: WebSocketEvent::FrameReceived(payload) => crate::network::WebSocketPayload = payload;
  }
  /// A `WebSocket` failed. Brings what the browser says of it.
  SocketError = "socketerror" {
    WebSocketEvent: WebSocketEvent::Error(message) => String = message;
  }
  /// A dialog opened. With a listener, the page waits until it is accepted
  /// or dismissed; without one, it is dismissed.
  Dialog = "dialog" {
    PageEvent: PageEvent::Dialog(dialog) => crate::dialog::Dialog = dialog;
    ContextEvent: ContextEvent::Dialog(dialog) => crate::dialog::Dialog = dialog;
  }
  /// A dialog closed.
  DialogClosed = "dialogclosed" {
    PageEvent: PageEvent::DialogClosed(dialog) => crate::dialog::Dialog = dialog;
    ContextEvent: ContextEvent::DialogClosed(dialog) => crate::dialog::Dialog = dialog;
  }
  /// A page asked for files.
  FileChooser = "filechooser" {
    PageEvent: PageEvent::FileChooser(chooser) => crate::file_chooser::FileChooser = chooser;
  }
  /// A frame was added to a page.
  FrameAttached = "frameattached" {
    PageEvent: PageEvent::FrameAttached(frame) => crate::backend::FrameInfo = frame;
    ContextEvent: ContextEvent::FrameAttached { page, frame_id } => crate::frame::Frame = page.frame_for_id(&frame_id);
  }
  /// A frame was removed. A page tells of its id.
  FrameDetached = "framedetached" {
    PageEvent: PageEvent::FrameDetached { frame_id } => String = frame_id;
    ContextEvent: ContextEvent::FrameDetached { page, frame_id } => crate::frame::Frame = page.frame_for_id(&frame_id);
  }
  /// A frame went to another URL, within its document or not.
  FrameNavigated = "framenavigated" {
    PageEvent: PageEvent::FrameNavigated(frame) | PageEvent::FrameNavigatedWithinDocument(frame)
      => crate::backend::FrameInfo = frame;
    ContextEvent: ContextEvent::FrameNavigated { page, frame_id } => crate::frame::Frame = page.frame_for_id(&frame_id);
  }
  /// A page's `load` event.
  Load = "load" {
    PageEvent: PageEvent::Load => () = ();
  }
  /// A page's `DOMContentLoaded` event.
  DomContentLoaded = "domcontentloaded" {
    PageEvent: PageEvent::DomContentLoaded => () = ();
  }
  /// The page, the context, the worker or the `WebSocket` closed.
  Close = "close" {
    PageEvent: PageEvent::Close => () = ();
    ContextEvent: ContextEvent::Close(context) => crate::context::BrowserContext = context;
    WorkerEvent: WorkerEvent::Close(worker) => crate::worker::Worker = worker;
    WebSocketEvent: WebSocketEvent::Close => () = ();
  }
  /// The page's process crashed.
  Crash = "crash" {
    PageEvent: PageEvent::Crash => () = ();
  }
  /// The page threw an error nothing caught.
  PageError = "pageerror" {
    PageEvent: PageEvent::PageError(error) => crate::web_error::WebError = error;
  }
  /// A page of the context threw an error nothing caught.
  WebError = "weberror" {
    ContextEvent: ContextEvent::WebError(error) => crate::web_error::WebError = error;
  }
  /// A download started.
  Download = "download" {
    PageEvent: PageEvent::Download(download) => crate::download::Download = download;
    ContextEvent: ContextEvent::Download(download) => crate::download::Download = download;
  }
  /// The page opened another.
  Popup = "popup" {
    PageEvent: PageEvent::Popup(page) => crate::page::Page = page;
  }
  /// The page started a dedicated worker.
  Worker = "worker" {
    PageEvent: PageEvent::Worker(worker) => crate::worker::Worker = worker;
  }
  /// A service worker started in the context.
  ServiceWorker = "serviceworker" {
    ContextEvent: ContextEvent::ServiceWorker(worker) => crate::worker::Worker = worker;
  }
  /// The context has a new page, opened here or by another page.
  Page = "page" {
    ContextEvent: ContextEvent::Page(page) => crate::page::Page = page;
  }
  /// A page of the context closed.
  PageClose = "pageclose" {
    ContextEvent: ContextEvent::PageClose(page) => crate::page::Page = page;
  }
  /// A page of the context loaded.
  PageLoad = "pageload" {
    ContextEvent: ContextEvent::PageLoad(page) => crate::page::Page = page;
  }
  /// The browser has a new context.
  Context = "context" {
    BrowserEvent: BrowserEvent::Context(context) => crate::context::BrowserContext = context;
  }
  /// The connection to the browser ended.
  Disconnected = "disconnected" {
    BrowserEvent: BrowserEvent::Disconnected(browser) => crate::browser::Browser = browser;
  }
}
