//! Native Firefox `components-v4` host (`wasm:js/{global,callbacks,cast}`): Polder's `DomHost`
//! for this app, plus pointer, wheel, and keyboard listeners, animation frames, a clock, the
//! canvas pixel/text hand-over, [`get`] and [`post`] through `XMLHttpRequest`, the query
//! `<textarea>`, local storage, and click listeners on elements built outside Polder. Polder
//! itself stays unaware of any of it.

use crate::exports::boxer::app::app_callbacks::{
    Guest as CallbacksGuest, GuestEventListener, GuestFrameCallback, GuestKeyListener, GuestMouseListener,
    GuestWheelListener,
};
use crate::wasm::js::{
    callbacks::{EventListener, FrameCallback, KeyListener, MouseListener, WheelListener},
    cast, console,
    global::{
        ArrayBuffer, CanvasRenderingContext2d, DomRect, Element, Event, HtmlCanvasElement, HtmlDocument, HtmlInputElement,
        HtmlTextAreaElement, ImageData, KeyboardEvent, MouseEvent, Uint8Array, Uint8ClampedArray, WheelEvent, XmlHttpRequest,
        add_event_listener, device_pixel_ratio, document, local_storage, performance, request_animation_frame,
    },
};
use polder_runtime::{DomElement, DomHost, DomInput, DomText};
use std::cell::RefCell;
use std::hint::black_box;
use std::rc::Rc;

pub const BOOT_LABEL: &str = "Boxer · Rust · Tender (Polder + Tenon) · native Wasm component, zero JS glue · relate backend";

pub fn log(msg: &str) {
    console::log(msg);
}

/// `performance.now()` in ms.
pub fn now() -> f64 {
    performance().now()
}

// ---------- callbacks (Rust closures behind wasm:js/callbacks) ----------

pub struct EventCb(RefCell<Box<dyn FnMut(&Event)>>);

impl GuestEventListener for EventCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&Event)>> = unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &Event) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct MouseCb(RefCell<Box<dyn FnMut(&MouseEvent)>>);

impl GuestMouseListener for MouseCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&MouseEvent)>> = unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &MouseEvent) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct WheelCb(RefCell<Box<dyn FnMut(&WheelEvent)>>);

impl GuestWheelListener for WheelCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&WheelEvent)>> = unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &WheelEvent) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

pub struct FrameCb(RefCell<Box<dyn FnMut(f64)>>);

impl GuestFrameCallback for FrameCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(f64)>> = unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, time: f64) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(time);
        }
    }
}

pub struct KeyCb(RefCell<Box<dyn FnMut(&KeyboardEvent)>>);

impl GuestKeyListener for KeyCb {
    fn new(closure_ptr: u64) -> Self {
        let boxed: Box<Box<dyn FnMut(&KeyboardEvent)>> = unsafe { Box::from_raw(closure_ptr as usize as *mut _) };
        Self(RefCell::new(*boxed))
    }
    fn call(&self, event: &KeyboardEvent) {
        if let Ok(mut f) = self.0.try_borrow_mut() {
            f(event);
        }
    }
}

impl CallbacksGuest for crate::Component {
    type EventListener = EventCb;
    type MouseListener = MouseCb;
    type WheelListener = WheelCb;
    type KeyListener = KeyCb;
    type FrameCallback = FrameCb;
}

/// `el.addEventListener(kind, f)` for keyboard events.
pub fn on_key(el: &El, kind: &str, f: impl FnMut(&KeyboardEvent) + 'static) {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&KeyboardEvent)>)) as usize as u64;
    let cb = KeyListener::new(ptr);
    el.0.add_key_listener(kind, &cb);
    std::mem::forget(cb);
}

/// `el.addEventListener(kind, f)` for plain events (clicks on elements built outside Polder).
pub fn on_event(el: &El, kind: &str, f: impl FnMut(&Event) + 'static) {
    let cb = event_listener(f);
    el.0.add_event_listener(kind, &cb);
    std::mem::forget(cb);
}

/// `window.addEventListener(kind, f)`.
pub fn on_window(kind: &str, f: impl FnMut(&Event) + 'static) {
    let cb = event_listener(f);
    add_event_listener(kind, &cb);
    std::mem::forget(cb);
}

/// The value of the `<input>` an event is about.
pub fn input_value(e: &Event) -> Option<String> {
    e.target().map(|t| cast::to_input(&t).value())
}

/// `el` as an `<input>`.
pub fn input(el: &El) -> HtmlInputElement {
    cast::to_input(&el.0)
}

pub fn pixel_ratio() -> f64 {
    device_pixel_ratio()
}

fn event_listener(f: impl FnMut(&Event) + 'static) -> EventListener {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&Event)>)) as usize as u64;
    EventListener::new(ptr)
}

/// `el.addEventListener(type, f)` for mouse events (the listener lives as long as the page).
pub fn on_mouse(el: &El, kind: &str, f: impl FnMut(&MouseEvent) + 'static) {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&MouseEvent)>)) as usize as u64;
    let cb = MouseListener::new(ptr);
    el.0.add_mouse_listener(kind, &cb);
    std::mem::forget(cb);
}

/// `el.addEventListener("wheel", f)`.
pub fn on_wheel(el: &El, f: impl FnMut(&WheelEvent) + 'static) {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(&WheelEvent)>)) as usize as u64;
    let cb = WheelListener::new(ptr);
    el.0.add_wheel_listener("wheel", &cb);
    std::mem::forget(cb);
}


thread_local! {
    static FRAME: RefCell<Option<FrameCallback>> = const { RefCell::new(None) };
}

/// Sets the one animation-frame handler (a Rust closure the browser can call).
pub fn on_frame(f: impl FnMut(f64) + 'static) {
    let ptr = Box::into_raw(Box::new(Box::new(f) as Box<dyn FnMut(f64)>)) as usize as u64;
    FRAME.with_borrow_mut(|cb| *cb = Some(FrameCallback::new(ptr)));
}

/// requestAnimationFrame(handler set with `on_frame`).
pub fn request_frame() {
    FRAME.with_borrow(|cb| {
        if let Some(cb) = cb {
            request_animation_frame(cb);
        }
    });
}

pub fn rect(el: &El) -> DomRect {
    el.0.get_bounding_client_rect()
}

/// A 2d canvas that receives whole frames as one pixel buffer (Tenon's zero-copy image-data),
/// and node captions drawn over it with `fillText`.
pub struct Screen {
    canvas: HtmlCanvasElement,
    ctx: CanvasRenderingContext2d,
    clamped: Uint8ClampedArray,
    image: ImageData,
}

impl Screen {
    /// Sets the canvas to this many pixels (which empties it).
    pub fn new(canvas: &El, w: u32, h: u32) -> Screen {
        canvas.set_attr("width", &w.to_string());
        canvas.set_attr("height", &h.to_string());
        let canvas = cast::to_canvas(&canvas.0);
        let ctx = canvas.get_context("2d").expect("2d context");
        let clamped = Uint8ClampedArray::new(w * h * 4);
        let image = ImageData::new(&clamped, w, h);
        Screen { canvas, ctx, clamped, image }
    }

    /// What is on the canvas, as a PNG `data:` URL.
    pub fn png(&self) -> String {
        self.canvas.to_data_url()
    }

    /// Two browser calls per frame, whatever the graph size.
    pub fn present(&self, rgba: &[u8]) {
        self.clamped.copy_from(rgba);
        self.ctx.put_image_data(&self.image, 0.0, 0.0);
    }

    /// Captions centred at (x, y), each with a white halo so it reads over edges.
    pub fn captions(&self, font: &str, halo: f64, color: &str, items: &[(f64, f64, String)]) {
        if items.is_empty() {
            return;
        }
        self.ctx.set_font(font);
        self.ctx.set_text_align("center");
        self.ctx.set_line_width(halo);
        self.ctx.set_stroke_style("rgba(255,255,255,0.9)");
        self.ctx.set_fill_style(color);
        for (x, y, text) in items {
            self.ctx.stroke_text(text, *x, *y);
            self.ctx.fill_text(text, *x, *y);
        }
    }
}

// ---------- Polder DomHost ----------

#[derive(Clone)]
pub struct El(pub Rc<Element>);

impl DomElement for El {
    fn set_attr(&self, name: &str, value: &str) {
        self.0.set_attribute(name, value);
    }
    fn set_class(&self, class: &str) {
        self.0.set_attribute("class", class);
    }
    fn set_text(&self, text: &str) {
        self.0.set_text_content(text);
    }
    fn append_child(&self, child: &Self) {
        self.0.append(&child.0);
    }
    fn remove(&self) {
        self.0.remove();
    }
}

impl DomText for El {
    fn set_text(&self, text: &str) {
        self.0.set_text_content(text);
    }
}

pub struct InputEl(HtmlInputElement);

impl DomInput for InputEl {
    fn value(&self) -> String {
        self.0.value()
    }
    fn set_value(&self, value: &str) {
        self.0.set_value(value);
    }
    fn checked(&self) -> bool {
        self.0.checked()
    }
    fn set_checked(&self, checked: bool) {
        self.0.set_checked(checked);
    }
    fn listen_input(&self, mut f: Box<dyn FnMut() + 'static>) {
        let cb = event_listener(move |_| f());
        self.0.add_event_listener("input", &cb);
    }
    fn listen_change(&self, mut f: Box<dyn FnMut() + 'static>) {
        let cb = event_listener(move |_| f());
        self.0.add_event_listener("change", &cb);
    }
}

pub struct BrowserDom {
    doc: HtmlDocument,
}

impl BrowserDom {
    pub fn new() -> Self {
        // Retain paired getters so release LTO never strips them from `wasm:js/global`.
        black_box(Element::text_content as fn(&_) -> _);
        black_box(Element::class_name as fn(&_) -> _);
        black_box(HtmlInputElement::value as fn(&_) -> _);
        black_box(HtmlInputElement::checked as fn(&_) -> _);
        black_box(HtmlTextAreaElement::value as fn(&_) -> _);
        black_box(CanvasRenderingContext2d::font as fn(&_) -> _);
        black_box(CanvasRenderingContext2d::fill_style as fn(&_) -> _);
        black_box(CanvasRenderingContext2d::stroke_style as fn(&_) -> _);
        black_box(CanvasRenderingContext2d::line_width as fn(&_) -> _);
        black_box(CanvasRenderingContext2d::text_align as fn(&_) -> _);
        black_box(XmlHttpRequest::response_type as fn(&_) -> _);
        Self { doc: document() }
    }

    pub fn mount_body(&self, root: &El) {
        self.doc.body().expect("document.body").append(&root.0);
    }
}

impl DomHost for BrowserDom {
    type Element = El;
    type Input = InputEl;
    type Text = El;

    fn create_element(&self, tag: &str) -> El {
        El(Rc::new(self.doc.create_element(tag)))
    }
    fn cast_input(&self, el: &El) -> Option<Rc<InputEl>> {
        Some(Rc::new(InputEl(cast::to_input(&el.0))))
    }
    fn wrap_text(&self, el: &El) -> Rc<El> {
        Rc::new(el.clone())
    }
    fn listen_click(&self, el: &El, mut f: Box<dyn FnMut() + 'static>) {
        let cb = event_listener(move |_| f());
        el.0.add_event_listener("click", &cb);
    }
}

// ---------- HTTP (XMLHttpRequest) ----------

/// A finished text request: status and body.
pub struct Response {
    pub status: u32,
    pub body: String,
}

/// Chunked zero-spike reader over a JS `ArrayBuffer` returned by `XMLHttpRequest`.
pub struct BinaryBody {
    _buf: ArrayBuffer,
    view: Uint8Array,
    len: usize,
}

impl BinaryBody {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn slice(&self, offset: usize, len: usize) -> Vec<u8> {
        if len == 0 {
            return Vec::new();
        }
        let end = (offset + len).min(self.len);
        self.view.subarray(offset as u32, end as u32)
    }

    pub fn to_string_lossy(&self) -> String {
        let bytes = self.slice(0, self.len);
        String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
}

/// A finished binary/arraybuffer request (can hold either raw `BXG1` columns or JSON text).
pub struct BinaryResponse {
    pub status: u32,
    pub body: Option<BinaryBody>,
    pub server_timing: Option<String>,
    pub loaded_at: f64,
}

/// `POST url` with a JSON body, reading the response as an `ArrayBuffer` so large binary
/// responses can be streamed in bounded chunks into Wasm linear memory without Base64/string spikes.
pub fn post_binary(url: &str, json: &str, done: impl FnOnce(BinaryResponse) + 'static) -> Request {
    request_binary(url, "application/json", Some(json), None, done)
}

/// `POST url` with a raw `application/octet-stream` body, reading the response as an `ArrayBuffer`.
pub fn post_bytes(url: &str, bytes: &[u8], done: impl FnOnce(BinaryResponse) + 'static) -> Request {
    request_binary(url, "application/octet-stream", None, Some(bytes), done)
}

fn request_binary(
    url: &str,
    content_type: &str,
    json: Option<&str>,
    raw_bytes: Option<&[u8]>,
    done: impl FnOnce(BinaryResponse) + 'static,
) -> Request {
    let xhr = XmlHttpRequest::new();
    let pending = Rc::new(RefCell::new(None::<XmlHttpRequest>));
    let done = Rc::new(RefCell::new(Some(done)));
    let (x, d) = (pending.clone(), done.clone());
    let load = event_listener(move |_| {
        let Some(x) = x.take() else { return };
        let loaded_at = now();
        let status = x.status();
        let server_timing = x.get_response_header("server-timing");
        let buf = x.response();
        let len = buf.byte_length() as usize;
        let view = Uint8Array::new(&buf);
        let body = Some(BinaryBody { _buf: buf, view, len });
        if let Some(f) = d.borrow_mut().take() {
            f(BinaryResponse { status, body, server_timing, loaded_at });
        }
    });
    let d = done;
    let x = pending.clone();
    let error = event_listener(move |_| {
        x.take();
        if let Some(f) = d.borrow_mut().take() {
            f(BinaryResponse { status: 0, body: None, server_timing: None, loaded_at: now() });
        }
    });
    xhr.add_event_listener("load", &load);
    xhr.add_event_listener("error", &error);
    xhr.open("POST", url);
    xhr.set_response_type("arraybuffer");
    xhr.set_request_header("Content-Type", content_type);
    if let Some(body) = json {
        xhr.send_body(body);
    } else if let Some(bytes) = raw_bytes {
        xhr.send_bytes(bytes);
    } else {
        xhr.send();
    }
    *pending.borrow_mut() = Some(xhr);
    std::mem::forget((load, error));
    Request(pending)
}

/// The `<textarea>` with this id (traps if the element is something else).
pub fn text_area(id: &str) -> HtmlTextAreaElement {
    document().text_area_by_id(id).expect("textarea")
}

/// `localStorage.getItem` / `setItem`.
pub fn stored(key: &str) -> Option<String> {
    local_storage().get_item(key)
}

pub fn store(key: &str, value: &str) {
    local_storage().set_item(key, value);
}

/// `GET url`, asynchronously. `done` runs once, from the `load` event, or with status 0 on a
/// network `error`. The two listeners live as long as the page: dropping one could free a closure
/// the browser is still about to call (or is calling, when `done` starts the next request). That
/// leaks two small closures per request.
pub fn get(url: &str, done: impl FnOnce(Response) + 'static) {
    request("GET", url, None, done);
}

/// `POST url` with a JSON body, asynchronously; otherwise like [`get`].
pub fn post(url: &str, json: &str, done: impl FnOnce(Response) + 'static) -> Request {
    request("POST", url, Some(json), done)
}

pub struct Request(Rc<RefCell<Option<XmlHttpRequest>>>);

impl Request {
    pub fn abort(self) {
        if let Some(xhr) = self.0.take() {
            xhr.abort();
        }
    }
}

fn request(method: &str, url: &str, json: Option<&str>, done: impl FnOnce(Response) + 'static) -> Request {
    // Drop the browser response buffer on completion or cancellation, even though
    // the callback resources themselves live for the lifetime of the page.
    let xhr = XmlHttpRequest::new();
    let pending = Rc::new(RefCell::new(None::<XmlHttpRequest>));
    let done = Rc::new(RefCell::new(Some(done)));
    let (x, d) = (pending.clone(), done.clone());
    let load = event_listener(move |_| {
        let Some(x) = x.take() else { return };
        let status = x.status();
        let body = x.response_text();
        if let Some(f) = d.borrow_mut().take() {
            f(Response { status, body });
        }
    });
    let d = done;
    let x = pending.clone();
    let error = event_listener(move |_| {
        x.take();
        if let Some(f) = d.borrow_mut().take() {
            f(Response { status: 0, body: String::new() });
        }
    });
    xhr.add_event_listener("load", &load);
    xhr.add_event_listener("error", &error);
    xhr.open(method, url);
    match json {
        Some(body) => {
            xhr.set_request_header("content-type", "application/json");
            xhr.send_body(body);
        }
        None => xhr.send(),
    }
    std::mem::forget(load);
    std::mem::forget(error);
    pending.replace(Some(xhr));
    Request(pending)
}
