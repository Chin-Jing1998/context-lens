use std::cell::RefCell;
use std::rc::Rc;

use gloo_timers::callback::Timeout;
use js_sys::{Array, Function, Object, Reflect};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{
    Animation, CustomEvent, CustomEventInit, Element, Event, HtmlElement, MediaQueryList,
    PointerEvent,
};

fn lens_handler() -> Option<(JsValue, Function)> {
    let window = web_sys::window()?;
    let webkit = Reflect::get(&window, &JsValue::from_str("webkit")).ok()?;
    if webkit.is_undefined() || webkit.is_null() {
        return None;
    }
    let handlers = Reflect::get(&webkit, &JsValue::from_str("messageHandlers")).ok()?;
    if handlers.is_undefined() || handlers.is_null() {
        return None;
    }
    let lens = Reflect::get(&handlers, &JsValue::from_str("lens")).ok()?;
    if lens.is_undefined() || lens.is_null() {
        return None;
    }
    let post = Reflect::get(&lens, &JsValue::from_str("postMessage"))
        .ok()?
        .dyn_into::<Function>()
        .ok()?;
    Some((lens, post))
}

pub fn has_bridge() -> bool {
    lens_handler().is_some()
}

pub fn post_bridge_pairs(pairs: &[(&str, &str)]) {
    let Some((lens, post)) = lens_handler() else {
        return;
    };
    let obj = Object::new();
    for &(key, value) in pairs {
        let _ = Reflect::set(&obj, &JsValue::from_str(key), &JsValue::from_str(value));
    }
    let _ = post.call1(&lens, &obj);
}

pub fn register_desktop_host_forwarder() {
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(host) = Reflect::get(&window, &JsValue::from_str("contextLensHost")) else {
        return;
    };
    if host.is_undefined() || host.is_null() {
        return;
    }
    let Ok(on_event) =
        Reflect::get(&host, &JsValue::from_str("onEvent")).and_then(|v| v.dyn_into::<Function>())
    else {
        return;
    };
    let cb = Closure::<dyn Fn(JsValue, JsValue)>::new(move |name: JsValue, detail: JsValue| {
        let Some(name_str) = name.as_string() else {
            return;
        };
        let Some(win) = web_sys::window() else {
            return;
        };
        let init = CustomEventInit::new();
        init.set_detail(&detail);
        if let Ok(evt) = CustomEvent::new_with_event_init_dict(&name_str, &init) {
            let _ = win.dispatch_event(&evt);
        }
    });
    let _ = on_event.call1(&host, cb.as_ref());
    cb.forget();
}

pub fn expose_escape_handler(handler: impl Fn() -> bool + 'static) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let cb = Closure::<dyn Fn() -> bool>::new(handler);
    let _ = Reflect::set(
        &window,
        &JsValue::from_str("contextLensEscape"),
        cb.as_ref(),
    );
    cb.forget();
}

pub fn storage_get(key: &str) -> Option<String> {
    let window = web_sys::window()?;
    let storage = window.local_storage().ok().flatten()?;
    storage
        .get_item(&format!("context-lens-{key}"))
        .ok()
        .flatten()
}

pub fn storage_set(key: &str, value: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    if let Ok(Some(storage)) = window.local_storage() {
        let _ = storage.set_item(&format!("context-lens-{key}"), value);
    }
}

pub fn document_root() -> Option<HtmlElement> {
    web_sys::window()?
        .document()?
        .document_element()?
        .dyn_into::<HtmlElement>()
        .ok()
}

pub fn set_root_dataset(key: &str, value: &str) {
    if let Some(root) = document_root() {
        let _ = root.dataset().set(key, value);
    }
}

pub fn get_root_dataset(key: &str) -> Option<String> {
    document_root().and_then(|root| root.dataset().get(key))
}

pub fn set_inert(el: &Element, inert: bool) {
    let _ = Reflect::set(el, &JsValue::from_str("inert"), &JsValue::from_bool(inert));
}

pub fn focus_no_scroll(el: &HtmlElement) {
    let opts = Object::new();
    let _ = Reflect::set(
        &opts,
        &JsValue::from_str("preventScroll"),
        &JsValue::from_bool(true),
    );
    if let Ok(focus_fn) =
        Reflect::get(el, &JsValue::from_str("focus")).and_then(|v| v.dyn_into::<Function>())
    {
        let _ = focus_fn.call1(el, &opts);
    } else {
        let _ = el.focus();
    }
}

pub fn is_element_visible(el: &Element) -> bool {
    el.get_client_rects().length() > 0
}

pub fn match_reduced_motion() -> Option<MediaQueryList> {
    web_sys::window()?
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
}

pub fn prefers_reduced_motion() -> bool {
    match_reduced_motion().is_some_and(|m| m.matches())
}

pub fn reduced_motion_active(ui_motion: &str) -> bool {
    prefers_reduced_motion()
        || get_root_dataset("reduceMotion").as_deref() == Some("true")
        || ui_motion == "instant"
}

pub fn timing_std_ms(fallback: f64) -> f64 {
    let Some(window) = web_sys::window() else {
        return fallback;
    };
    let Some(root) = document_root() else {
        return fallback;
    };
    let Ok(Some(style)) = window.get_computed_style(&root) else {
        return fallback;
    };
    let Ok(raw) = style.get_property_value("--timing-std") else {
        return fallback;
    };
    let trimmed = raw.trim();
    let parsed = if let Some(ms) = trimmed.strip_suffix("ms") {
        ms.trim().parse::<f64>().ok()
    } else if let Some(sec) = trimmed.strip_suffix('s') {
        sec.trim().parse::<f64>().ok().map(|s| s * 1000.0)
    } else {
        trimmed.parse::<f64>().ok()
    };
    parsed
        .filter(|&v| v > 0.0 && v.is_finite())
        .unwrap_or(fallback)
}

pub fn animate_slide(
    el: &Element,
    from_opacity: f64,
    from_transform: &str,
    to_transform: &str,
    duration_ms: f64,
    easing: &str,
) -> Option<Animation> {
    let animate_fn = Reflect::get(el, &JsValue::from_str("animate"))
        .ok()?
        .dyn_into::<Function>()
        .ok()?;
    let frame0 = Object::new();
    let _ = Reflect::set(
        &frame0,
        &JsValue::from_str("opacity"),
        &JsValue::from_f64(from_opacity),
    );
    let _ = Reflect::set(
        &frame0,
        &JsValue::from_str("transform"),
        &JsValue::from_str(from_transform),
    );
    let frame1 = Object::new();
    let _ = Reflect::set(
        &frame1,
        &JsValue::from_str("opacity"),
        &JsValue::from_f64(1.0),
    );
    let _ = Reflect::set(
        &frame1,
        &JsValue::from_str("transform"),
        &JsValue::from_str(to_transform),
    );
    let frames = Array::of2(&frame0, &frame1);
    let opts = Object::new();
    let _ = Reflect::set(
        &opts,
        &JsValue::from_str("duration"),
        &JsValue::from_f64(duration_ms),
    );
    let _ = Reflect::set(
        &opts,
        &JsValue::from_str("easing"),
        &JsValue::from_str(easing),
    );
    animate_fn
        .call2(el, &frames, &opts)
        .ok()?
        .dyn_into::<Animation>()
        .ok()
}

pub fn cancel_animation(slot: &mut Option<Animation>) {
    if let Some(anim) = slot.take() {
        anim.cancel();
    }
}

pub fn attach_auto_scrollbar(el: &HtmlElement) {
    let _ = el.class_list().add_1("auto-scrollbar");
    let timer_slot: Rc<RefCell<Option<Timeout>>> = Rc::new(RefCell::new(None));

    let make_reveal = {
        let el = el.clone();
        let timer_slot = timer_slot.clone();
        move || {
            let _ = el.dataset().set("scrollActive", "true");
            let el_clear = el.clone();
            let timeout = Timeout::new(900, move || {
                el_clear.dataset().delete("scrollActive");
            });
            *timer_slot.borrow_mut() = Some(timeout);
        }
    };

    let is_doc_root = document_root().is_some_and(|root| root == *el);
    let scroll_cb = {
        let reveal = make_reveal.clone();
        Closure::<dyn Fn(Event)>::new(move |_| reveal())
    };
    let scroll_opts = web_sys::AddEventListenerOptions::new();
    scroll_opts.set_passive(true);
    if is_doc_root {
        if let Some(win) = web_sys::window() {
            let _ = win.add_event_listener_with_callback_and_add_event_listener_options(
                "scroll",
                scroll_cb.as_ref().unchecked_ref(),
                &scroll_opts,
            );
        }
    } else {
        let _ = el.add_event_listener_with_callback_and_add_event_listener_options(
            "scroll",
            scroll_cb.as_ref().unchecked_ref(),
            &scroll_opts,
        );
    }
    scroll_cb.forget();

    let enter_cb = {
        let reveal = make_reveal.clone();
        Closure::<dyn Fn(Event)>::new(move |_| reveal())
    };
    let _ = el.add_event_listener_with_callback_and_add_event_listener_options(
        "pointerenter",
        enter_cb.as_ref().unchecked_ref(),
        &scroll_opts,
    );
    enter_cb.forget();

    let el_move = el.clone();
    let move_cb = Closure::<dyn Fn(PointerEvent)>::new(move |evt: PointerEvent| {
        if f64::from(evt.client_x()) >= el_move.get_bounding_client_rect().right() - 14.0 {
            make_reveal();
        }
    });
    let _ = el.add_event_listener_with_callback_and_add_event_listener_options(
        "pointermove",
        move_cb.as_ref().unchecked_ref(),
        &scroll_opts,
    );
    move_cb.forget();
}

pub fn show_toast(message: &str, duration_ms: u32) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(body) = doc.body() else {
        return;
    };
    let Ok(div) = doc.create_element("div") else {
        return;
    };
    let Ok(toast) = div.dyn_into::<HtmlElement>() else {
        return;
    };
    toast.set_class_name("toast glass");
    toast.set_text_content(Some(message));
    let _ = body.append_child(&toast);

    let toast_fade = toast.clone();
    Timeout::new(duration_ms, move || {
        let _ = toast_fade.style().set_property("opacity", "0");
        let _ = toast_fade
            .style()
            .set_property("transition", "opacity 150ms");
        let toast_rm = toast_fade.clone();
        Timeout::new(160, move || {
            toast_rm.remove();
        })
        .forget();
    })
    .forget();
}

pub fn now_perf_ms() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map(|p| p.now())
        .unwrap_or_else(js_sys::Date::now)
}
