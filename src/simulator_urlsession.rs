//! `NSURLSession` data tasks on the host.
//!
//! The app sees `NSURLSession` (the shared session and sessions made from a
//! configuration), `NSURLSessionConfiguration`, `NSURLRequest` and
//! `NSMutableURLRequest`, `NSURLSessionDataTask`, and `NSHTTPURLResponse` as
//! service objects. `resume` runs the request with [`simulator_http`] on a host
//! thread, and the completion handler gets the body as `NSData`, the response,
//! or an `NSURLErrorDomain` error, on the main thread once the app's run loop
//! is idle, as the services deliver their other completion handlers. iOS calls
//! it on the session's delegate queue, a background queue for the shared
//! session. Session delegates, upload and download tasks, caching, and cookies
//! aren't modelled.

use std::sync::{Arc, Mutex};

use crate::{
    simulator_darwin::SyntheticClass,
    simulator_http::{self, Failure, Request, Response},
    simulator_net::NetworkMode,
    simulator_services::{Args, Call, Reply, ServiceObject, ServicesGuest},
};

/// `NSURLSessionTaskState`.
const RUNNING: u64 = 0;
const SUSPENDED: u64 = 1;
const COMPLETED: u64 = 3;

#[derive(Clone, Debug, PartialEq)]
pub enum UrlObject {
    Session,
    Configuration,
    Request {
        url: Vec<u8>,
        method: Vec<u8>,
        headers: Vec<(Vec<u8>, Vec<u8>)>,
        body: Vec<u8>,
        timeout: f64,
    },
    Task {
        identifier: u64,
        request: u64,
        completion: u64,
        state: u64,
        response: u64,
    },
    Response {
        url: Vec<u8>,
        status: u16,
        headers: Vec<(String, String)>,
        length: usize,
    },
}

impl UrlObject {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::Session => SyntheticClass::NsUrlSession,
            Self::Configuration => SyntheticClass::NsUrlSessionConfiguration,
            Self::Request { .. } => SyntheticClass::NsUrlRequest,
            Self::Task { .. } => SyntheticClass::NsUrlSessionTask,
            Self::Response { .. } => SyntheticClass::NsUrlResponse,
        }
    }

    fn new_request(url: Vec<u8>, timeout: f64) -> Self {
        Self::Request {
            url,
            method: b"GET".to_vec(),
            headers: Vec::new(),
            body: Vec::new(),
            timeout,
        }
    }
}

pub fn is_url_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::NsUrlSession
            | SyntheticClass::NsUrlSessionConfiguration
            | SyntheticClass::NsUrlRequest
            | SyntheticClass::NsUrlSessionTask
            | SyntheticClass::NsUrlResponse
    )
}

pub fn new_instance(class: SyntheticClass) -> Option<ServiceObject> {
    Some(ServiceObject::Url(match class {
        SyntheticClass::NsUrlRequest => UrlObject::new_request(Vec::new(), 60.0),
        SyntheticClass::NsUrlSessionConfiguration => UrlObject::Configuration,
        _ => return None,
    }))
}

/// The argument register of a completion handler the session keeps.
pub fn block_argument(selector: &[u8]) -> Option<usize> {
    matches!(
        selector,
        b"dataTaskWithURL:completionHandler:" | b"dataTaskWithRequest:completionHandler:"
    )
    .then_some(3)
}

type Finished = Arc<Mutex<Vec<(u64, Result<Response, Failure>)>>>;

/// The URL sessions' state for one app run.
#[derive(Default)]
pub struct UrlSessions {
    shared: Option<u64>,
    next_identifier: u64,
    running: usize,
    finished: Finished,
}

impl UrlSessions {
    /// Whether a request is still running on the host.
    pub fn pending(&self) -> bool {
        self.running > 0
    }

    /// Whether a finished request waits for its completion handler.
    pub fn has_results(&self) -> bool {
        // Every finished request still counts as running until delivered.
        self.running > 0
            && !self
                .finished
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_empty()
    }

    pub fn class_message(
        &mut self,
        class: SyntheticClass,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let value = match (class, selector) {
            (SyntheticClass::NsUrlSession, b"sharedSession") => match self.shared {
                Some(session) => session,
                None => {
                    let session = guest.alloc(ServiceObject::Url(UrlObject::Session))?;
                    self.shared = Some(session);
                    session
                }
            },
            (
                SyntheticClass::NsUrlSession,
                b"sessionWithConfiguration:" | b"sessionWithConfiguration:delegate:delegateQueue:",
            ) => guest.alloc(ServiceObject::Url(UrlObject::Session))?,
            (
                SyntheticClass::NsUrlSessionConfiguration,
                b"defaultSessionConfiguration" | b"ephemeralSessionConfiguration",
            ) => guest.alloc(ServiceObject::Url(UrlObject::Configuration))?,
            (SyntheticClass::NsUrlRequest, b"requestWithURL:") => {
                let url = guest.url_text(x[2]).unwrap_or_default();
                guest.alloc(ServiceObject::Url(UrlObject::new_request(url, 60.0)))?
            }
            (SyntheticClass::NsUrlRequest, b"requestWithURL:cachePolicy:timeoutInterval:") => {
                let url = guest.url_text(x[2]).unwrap_or_default();
                guest.alloc(ServiceObject::Url(UrlObject::new_request(url, args.d0)))?
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    pub fn instance_message(
        &mut self,
        object: &UrlObject,
        receiver: u64,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let value = match (object, selector) {
            (UrlObject::Request { .. }, b"initWithURL:") => {
                let url = guest.url_text(x[2]).unwrap_or_default();
                set(guest, receiver, UrlObject::new_request(url, 60.0));
                receiver
            }
            (UrlObject::Request { .. }, b"initWithURL:cachePolicy:timeoutInterval:") => {
                let url = guest.url_text(x[2]).unwrap_or_default();
                set(guest, receiver, UrlObject::new_request(url, args.d0));
                receiver
            }
            (
                UrlObject::Request { .. },
                b"copy" | b"mutableCopy" | b"copyWithZone:" | b"mutableCopyWithZone:",
            ) => guest.alloc(ServiceObject::Url(object.clone()))?,
            (UrlObject::Request { url, .. }, b"URL") => guest.url(url)?,
            (UrlObject::Request { method, .. }, b"HTTPMethod") => guest.string(method)?,
            (UrlObject::Request { body, .. }, b"HTTPBody") => {
                if body.is_empty() {
                    0
                } else {
                    guest.data(body)?
                }
            }
            (UrlObject::Request { timeout, .. }, b"timeoutInterval") => {
                return Ok(Some(Reply::Float(*timeout)));
            }
            (UrlObject::Request { headers, .. }, b"allHTTPHeaderFields") => {
                let mut dictionary = plist::Dictionary::new();
                for (name, value) in headers {
                    dictionary.insert(
                        String::from_utf8_lossy(name).into_owned(),
                        plist::Value::String(String::from_utf8_lossy(value).into_owned()),
                    );
                }
                guest.plist_object(&plist::Value::Dictionary(dictionary))?
            }
            (UrlObject::Request { headers, .. }, b"valueForHTTPHeaderField:") => {
                let name = guest.string_bytes(x[2]).unwrap_or_default();
                match headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(&name))
                {
                    Some((_, value)) => guest.string(value)?,
                    None => 0,
                }
            }
            (
                UrlObject::Request { .. },
                b"setHTTPMethod:"
                | b"setHTTPBody:"
                | b"setTimeoutInterval:"
                | b"setValue:forHTTPHeaderField:"
                | b"addValue:forHTTPHeaderField:"
                | b"setAllHTTPHeaderFields:"
                | b"setURL:"
                | b"setCachePolicy:"
                | b"setHTTPShouldHandleCookies:"
                | b"setAllowsCellularAccess:",
            ) => {
                let mut updated = object.clone();
                if let UrlObject::Request {
                    url,
                    method,
                    headers,
                    body,
                    timeout,
                } = &mut updated
                {
                    match selector {
                        b"setHTTPMethod:" => {
                            *method = guest.string_bytes(x[2]).unwrap_or_else(|| b"GET".to_vec());
                        }
                        b"setHTTPBody:" => *body = guest.data_bytes(x[2]).unwrap_or_default(),
                        b"setTimeoutInterval:" => *timeout = args.d0,
                        b"setURL:" => *url = guest.url_text(x[2]).unwrap_or_default(),
                        b"setValue:forHTTPHeaderField:" | b"addValue:forHTTPHeaderField:" => {
                            let name = guest.string_bytes(x[3]).unwrap_or_default();
                            let value = guest.string_bytes(x[2]);
                            let existing = headers
                                .iter()
                                .position(|(key, _)| key.eq_ignore_ascii_case(&name));
                            match (selector, value, existing) {
                                (_, None, Some(index)) => {
                                    headers.remove(index);
                                }
                                (b"addValue:forHTTPHeaderField:", Some(value), Some(index)) => {
                                    headers[index].1.extend_from_slice(b",");
                                    headers[index].1.extend_from_slice(&value);
                                }
                                (_, Some(value), Some(index)) => headers[index].1 = value,
                                (_, Some(value), None) => headers.push((name, value)),
                                (_, None, None) => {}
                            }
                        }
                        b"setAllHTTPHeaderFields:" => {
                            headers.clear();
                            if let Some(plist::Value::Dictionary(fields)) = guest.plist(x[2]) {
                                for (name, value) in fields {
                                    if let Some(value) = value.as_string() {
                                        headers
                                            .push((name.into_bytes(), value.as_bytes().to_vec()));
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                set(guest, receiver, updated);
                0
            }
            (
                UrlObject::Session,
                b"dataTaskWithURL:completionHandler:"
                | b"dataTaskWithRequest:completionHandler:"
                | b"dataTaskWithURL:"
                | b"dataTaskWithRequest:",
            ) => {
                let request = if selector.starts_with(b"dataTaskWithURL:") {
                    let url = guest.url_text(x[2]).unwrap_or_default();
                    guest.alloc(ServiceObject::Url(UrlObject::new_request(url, 60.0)))?
                } else {
                    // The task keeps a copy of the request.
                    match guest.object(x[2]) {
                        Some(ServiceObject::Url(request @ UrlObject::Request { .. })) => {
                            let request = request.clone();
                            guest.alloc(ServiceObject::Url(request))?
                        }
                        _ => return Err("dataTaskWithRequest: needs an NSURLRequest.".into()),
                    }
                };
                self.next_identifier += 1;
                guest.alloc(ServiceObject::Url(UrlObject::Task {
                    identifier: self.next_identifier,
                    request,
                    completion: if selector.ends_with(b"completionHandler:") {
                        x[3]
                    } else {
                        0
                    },
                    state: SUSPENDED,
                    response: 0,
                }))?
            }
            (
                UrlObject::Session,
                b"finishTasksAndInvalidate"
                | b"invalidateAndCancel"
                | b"flushWithCompletionHandler:"
                | b"resetWithCompletionHandler:",
            ) => 0,
            (UrlObject::Session, b"configuration") => {
                guest.alloc(ServiceObject::Url(UrlObject::Configuration))?
            }
            (UrlObject::Configuration, _) if selector.starts_with(b"set") => 0,
            (UrlObject::Task { state, request, .. }, b"resume") => {
                if *state == SUSPENDED {
                    let Some(ServiceObject::Url(UrlObject::Request {
                        url,
                        method,
                        headers,
                        body,
                        timeout,
                    })) = guest.object(*request).cloned()
                    else {
                        return Err("The data task lost its request.".into());
                    };
                    let mut updated = object.clone();
                    if let UrlObject::Task { state, .. } = &mut updated {
                        *state = RUNNING;
                    }
                    set(guest, receiver, updated);
                    self.start(
                        receiver,
                        Request {
                            method: String::from_utf8_lossy(&method).into_owned(),
                            url: String::from_utf8_lossy(&url).into_owned(),
                            headers: headers
                                .iter()
                                .map(|(name, value)| {
                                    (
                                        String::from_utf8_lossy(name).into_owned(),
                                        String::from_utf8_lossy(value).into_owned(),
                                    )
                                })
                                .collect(),
                            body,
                            timeout,
                        },
                    );
                }
                0
            }
            (UrlObject::Task { .. }, b"cancel" | b"suspend") => 0,
            (UrlObject::Task { state, .. }, b"state") => *state,
            (UrlObject::Task { identifier, .. }, b"taskIdentifier") => *identifier,
            (UrlObject::Task { response, .. }, b"response") => *response,
            (UrlObject::Task { request, .. }, b"originalRequest" | b"currentRequest") => *request,
            (UrlObject::Task { .. }, b"error") => 0,
            (UrlObject::Response { status, .. }, b"statusCode") => u64::from(*status),
            (UrlObject::Response { url, .. }, b"URL") => guest.url(url)?,
            (UrlObject::Response { headers, .. }, b"allHeaderFields") => {
                let mut dictionary = plist::Dictionary::new();
                for (name, value) in headers {
                    dictionary.insert(name.clone(), plist::Value::String(value.clone()));
                }
                guest.plist_object(&plist::Value::Dictionary(dictionary))?
            }
            (UrlObject::Response { headers, .. }, b"valueForHTTPHeaderField:") => {
                let name = String::from_utf8_lossy(&guest.string_bytes(x[2]).unwrap_or_default())
                    .into_owned();
                match headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(&name))
                {
                    Some((_, value)) => guest.string(value.as_bytes())?,
                    None => 0,
                }
            }
            (UrlObject::Response { headers, .. }, b"MIMEType" | b"textEncodingName") => {
                let content_type = headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("Content-Type"))
                    .map(|(_, value)| value.as_str());
                let part = content_type.and_then(|value| {
                    let mut parts = value.split(';').map(str::trim);
                    let mime = parts.next().filter(|mime| !mime.is_empty());
                    if selector == b"MIMEType" {
                        mime.map(str::to_ascii_lowercase)
                    } else {
                        parts
                            .find_map(|part| part.strip_prefix("charset="))
                            .map(|charset| charset.trim_matches('"').to_ascii_lowercase())
                    }
                });
                match part {
                    Some(part) => guest.string(part.as_bytes())?,
                    None => 0,
                }
            }
            (UrlObject::Response { length, .. }, b"expectedContentLength") => *length as u64,
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    fn start(&mut self, task: u64, request: Request) {
        self.running += 1;
        let finished = Arc::clone(&self.finished);
        let mode = NetworkMode::from_env();
        let spawned = std::thread::Builder::new()
            .name("ycode-urlsession".into())
            .spawn(move || {
                let result = simulator_http::fetch(request, mode);
                finished
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((task, result));
            });
        if spawned.is_err() {
            self.finished
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((
                    task,
                    Err(Failure {
                        code: simulator_http::CANNOT_CONNECT_TO_HOST,
                        description: "Could not start the request.".into(),
                    }),
                ));
        }
    }

    /// The completion handler call for the next finished request.
    pub fn next_call(&mut self, guest: &mut dyn ServicesGuest) -> Result<Option<Call>, String> {
        let next = {
            let mut finished = self.finished.lock().unwrap_or_else(|p| p.into_inner());
            (!finished.is_empty()).then(|| finished.remove(0))
        };
        let Some((task, result)) = next else {
            return Ok(None);
        };
        self.running = self.running.saturating_sub(1);
        let Some(ServiceObject::Url(UrlObject::Task { completion, .. })) =
            guest.object(task).cloned()
        else {
            return Ok(None);
        };
        let (data, response, error) = match result {
            Ok(response) => {
                let body = guest.data(&response.body)?;
                let object = guest.alloc(ServiceObject::Url(UrlObject::Response {
                    url: response.url.into_bytes(),
                    status: response.status,
                    length: response.body.len(),
                    headers: response.headers,
                }))?;
                (body, object, 0)
            }
            Err(failure) => {
                let error = guest.alloc(ServiceObject::Error {
                    domain: b"NSURLErrorDomain".to_vec(),
                    code: failure.code,
                    description: failure.description.into_bytes(),
                })?;
                (0, 0, error)
            }
        };
        if let Some(ServiceObject::Url(UrlObject::Task {
            state,
            response: slot,
            ..
        })) = guest.object_mut(task)
        {
            *state = COMPLETED;
            *slot = response;
        }
        Ok((completion != 0).then_some(Call::Block {
            block: completion,
            args: [data, response, error],
        }))
    }
}

fn set(guest: &mut dyn ServicesGuest, receiver: u64, object: UrlObject) {
    if let Some(slot) = guest.object_mut(receiver) {
        *slot = ServiceObject::Url(object);
    }
}
