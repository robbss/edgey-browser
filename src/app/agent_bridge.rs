use super::*;

pub struct PendingAgentTabWait {
    tab_id: u64,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    wait_for_load: bool,
    deadline: Instant,
}

pub struct PendingAgentNavWait {
    tab_id: u64,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    deadline: Instant,
}

pub(super) fn set_agent_status(state_rc: &Rc<RefCell<AppState>>, text: impl Into<String>) {
    {
        let mut st = state_rc.borrow_mut();
        st.agent_status_text = text.into();
        st.agent_status_until = Some(Instant::now() + std::time::Duration::from_secs(4));
    }
    push_chrome_state(state_rc);
}

pub(super) fn resolve_agent_workspace(
    st: &mut AppState,
    ws_spec: Option<&str>,
    create_if_missing: bool,
) -> Result<(i64, String), String> {
    let Some(raw) = ws_spec.map(str::trim).filter(|s| !s.is_empty()) else {
        let name = st
            .workspaces
            .iter()
            .find(|w| w.id == st.active_workspace_id)
            .map(|w| w.name.clone())
            .unwrap_or_else(|| "Main".to_string());
        return Ok((st.active_workspace_id, name));
    };

    if let Ok(id) = raw.parse::<i64>() {
        if let Some(ws) = st.workspaces.iter().find(|w| w.id == id) {
            return Ok((ws.id, ws.name.clone()));
        }
    }
    if let Some(ws) = st
        .workspaces
        .iter()
        .find(|w| w.name.eq_ignore_ascii_case(raw))
    {
        return Ok((ws.id, ws.name.clone()));
    }
    if create_if_missing {
        let ws = st.storage.create_workspace(raw);
        if ws.id > 0 {
            st.workspaces = st.storage.list_workspaces();
            return Ok((ws.id, ws.name));
        }
        return Err(format!("Failed to create workspace '{raw}'."));
    }
    Err(format!(
        "Workspace '{raw}' not found. Pass create_workspace: true to create it."
    ))
}

pub(super) fn get_agent_tab_webview(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
) -> Result<(ICoreWebView2, String, String), String> {
    let st = state_rc.borrow();
    let Some(tab) = st.tabs.iter().find(|t| t.id == tab_id) else {
        return Err(format!("Tab {tab_id} not found."));
    };
    if !tab.agent_accessible {
        return Err(format!(
            "Tab {tab_id} is not shared with AI agents. Only agent-opened or explicitly shared tabs can be accessed."
        ));
    }
    if tab.url.starts_with("edgey://") {
        return Err("Internal edgey:// pages are blocked from AI agent access.".to_string());
    }
    let Some(ref wv) = tab.webview else {
        return Err(format!("Tab {tab_id} webview is still initializing."));
    };
    Ok((wv.clone(), tab.url.clone(), tab.title.clone()))
}

pub(super) fn resolve_pending_agent_tab_waits(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, is_load: bool) {
    let resolved: Vec<(PendingAgentTabWait, serde_json::Value)> = {
        let mut st = state_rc.borrow_mut();
        let info = st.tabs.iter().find(|t| t.id == tab_id).map(|t| {
            let ws_name = st
                .workspaces
                .iter()
                .find(|w| w.id == t.workspace_id)
                .map(|w| w.name.clone())
                .unwrap_or_else(|| "Main".to_string());
            serde_json::json!({
                "tab_id": t.id,
                "workspace_id": t.workspace_id,
                "workspace_name": ws_name,
                "url": t.url,
                "title": t.title,
                "viewport": { "width": t.agent_viewport.0, "height": t.agent_viewport.1 },
            })
        });
        let Some(info) = info else { return };
        let mut ready = Vec::new();
        let mut keep = Vec::new();
        for w in st.pending_agent_tab_waits.drain(..) {
            if w.tab_id == tab_id && (is_load || !w.wait_for_load) {
                ready.push((w, info.clone()));
            } else {
                keep.push(w);
            }
        }
        st.pending_agent_tab_waits = keep;
        ready
    };
    for (w, info) in resolved {
        w.rpc.reply_ok(info);
    }
}

pub(super) fn resolve_pending_agent_nav_waits(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let resolved: Vec<(PendingAgentNavWait, serde_json::Value)> = {
        let mut st = state_rc.borrow_mut();
        let info = st.tabs.iter().find(|t| t.id == tab_id).map(|t| {
            serde_json::json!({
                "tab_id": t.id,
                "url": t.url,
                "title": t.title,
            })
        });
        let Some(info) = info else { return };
        let mut ready = Vec::new();
        let mut keep = Vec::new();
        for w in st.pending_agent_nav_waits.drain(..) {
            if w.tab_id == tab_id {
                ready.push((w, info.clone()));
            } else {
                keep.push(w);
            }
        }
        st.pending_agent_nav_waits = keep;
        ready
    };
    for (w, info) in resolved {
        w.rpc.reply_ok(info);
    }
}

pub(super) fn expire_agent_waits(state_rc: &Rc<RefCell<AppState>>) {
    let now = Instant::now();
    let (expired_tabs, expired_navs) = {
        let mut st = state_rc.borrow_mut();
        let mut et = Vec::new();
        let mut kt = Vec::new();
        for w in st.pending_agent_tab_waits.drain(..) {
            if now >= w.deadline {
                et.push(w);
            } else {
                kt.push(w);
            }
        }
        st.pending_agent_tab_waits = kt;

        let mut en = Vec::new();
        let mut kn = Vec::new();
        for w in st.pending_agent_nav_waits.drain(..) {
            if now >= w.deadline {
                en.push(w);
            } else {
                kn.push(w);
            }
        }
        st.pending_agent_nav_waits = kn;
        (et, en)
    };
    for w in expired_tabs {
        w.rpc.reply_err(format!("Timed out waiting for tab {} to load.", w.tab_id));
    }
    for w in expired_navs {
        w.rpc.reply_err(format!("Timed out waiting for navigation on tab {}.", w.tab_id));
    }
}

pub(super) fn handle_agent_cdp_event(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    event: &'static str,
    payload: serde_json::Value,
) {
    let mut st = state_rc.borrow_mut();
    let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
        return;
    };
    let ts = crate::agent::now_epoch_ms();
    match event {
        "Runtime.consoleAPICalled" => {
            let level = payload
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("log")
                .to_string();
            let text = payload
                .get("args")
                .and_then(|v| v.as_array())
                .map(|args| {
                    args.iter()
                        .map(|a| {
                            if let Some(s) = a.get("value").and_then(|v| v.as_str()) {
                                s.to_string()
                            } else if let Some(v) = a.get("value") {
                                v.to_string()
                            } else if let Some(d) = a.get("description").and_then(|v| v.as_str()) {
                                d.to_string()
                            } else {
                                a.get("type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("undefined")
                                    .to_string()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            if tab.agent_console_logs.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_console_logs.pop_front();
            }
            tab.agent_console_logs.push_back(crate::agent::AgentConsoleEntry {
                level,
                text,
                timestamp_ms: ts,
            });
        }
        "Runtime.exceptionThrown" => {
            let desc = payload
                .pointer("/exceptionDetails/exception/description")
                .or_else(|| payload.pointer("/exceptionDetails/text"))
                .and_then(|v| v.as_str())
                .unwrap_or("Uncaught exception")
                .to_string();
            if tab.agent_console_logs.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_console_logs.pop_front();
            }
            tab.agent_console_logs.push_back(crate::agent::AgentConsoleEntry {
                level: "error".to_string(),
                text: desc,
                timestamp_ms: ts,
            });
        }
        "Network.requestWillBeSent" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_add(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let url = payload
                .pointer("/request/url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let method = payload
                .pointer("/request/method")
                .and_then(|v| v.as_str())
                .unwrap_or("GET")
                .to_string();
            let resource_type = payload
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("Other")
                .to_string();
            if tab.agent_network_requests.len() >= crate::agent::AGENT_LOG_CAP {
                tab.agent_network_requests.pop_front();
            }
            tab.agent_network_requests.push_back(crate::agent::AgentNetworkEntry {
                request_id: req_id,
                url,
                method,
                resource_type,
                status: None,
                status_text: String::new(),
                mime_type: String::new(),
                failed: false,
                error_text: String::new(),
                started_ms: ts,
                duration_ms: None,
            });
        }
        "Network.responseReceived" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_sub(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(entry) = tab
                .agent_network_requests
                .iter_mut()
                .rev()
                .find(|e| e.request_id == req_id)
            {
                entry.status = payload
                    .pointer("/response/status")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u16);
                entry.status_text = payload
                    .pointer("/response/statusText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.mime_type = payload
                    .pointer("/response/mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.duration_ms = Some(ts.saturating_sub(entry.started_ms));
            }
        }
        "Network.loadingFailed" => {
            tab.agent_inflight_requests = tab.agent_inflight_requests.saturating_sub(1);
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(entry) = tab
                .agent_network_requests
                .iter_mut()
                .rev()
                .find(|e| e.request_id == req_id)
            {
                entry.failed = true;
                entry.error_text = payload
                    .get("errorText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Failed")
                    .to_string();
                entry.duration_ms = Some(ts.saturating_sub(entry.started_ms));
            }
        }
        _ => {}
    }
}

pub(super) fn cdp_eval_json<F>(wv: &ICoreWebView2, expr: &str, await_promise: bool, on_done: F)
where
    F: FnOnce(Result<serde_json::Value, String>) + 'static,
{
    let params = serde_json::json!({
        "expression": expr,
        "returnByValue": true,
        "awaitPromise": await_promise,
        "userGesture": true,
    })
    .to_string();
    crate::webview::call_cdp_method(wv, "Runtime.evaluate", &params, move |res| match res {
        Ok(val) => {
            if let Some(ex) = val.get("exceptionDetails") {
                let msg = ex
                    .pointer("/exception/description")
                    .or_else(|| ex.get("text"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("JavaScript exception");
                on_done(Err(msg.to_string()));
                return;
            }
            let out = val
                .pointer("/result/value")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            on_done(Ok(out));
        }
        Err(e) => on_done(Err(e)),
    });
}

/// Clicks with real mouse input.
fn dispatch_cdp_click(
    wv: &ICoreWebView2,
    (x, y): (f64, f64),
    clicks: i32,
    on_done: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let event = move |kind: &str| {
        serde_json::json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": clicks }).to_string()
    };
    let wv_c = wv.clone();
    let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
    crate::webview::call_cdp_method(wv, "Input.dispatchMouseEvent", &mv, move |_| {
        let wv_up = wv_c.clone();
        crate::webview::call_cdp_method(&wv_c, "Input.dispatchMouseEvent", &event("mousePressed"), move |_| {
            crate::webview::call_cdp_method(&wv_up, "Input.dispatchMouseEvent", &event("mouseReleased"), move |r| {
                on_done(r.map(|_| ()));
            });
        });
    });
}

pub(super) fn dispatch_cdp_key(wv: &ICoreWebView2, spec: &str, on_done: Box<dyn FnOnce(Result<(), String>) + 'static>) {
    let ks = crate::agent::parse_key_spec(spec);
    let mut down = serde_json::json!({
        "type": if ks.text.is_some() { "keyDown" } else { "rawKeyDown" },
        "modifiers": ks.modifiers,
        "key": ks.key,
        "code": ks.code,
        "windowsVirtualKeyCode": ks.vk,
        "nativeVirtualKeyCode": ks.vk,
    });
    if let Some(ref txt) = ks.text {
        down["text"] = serde_json::Value::String(txt.clone());
    }
    let up = serde_json::json!({
        "type": "keyUp",
        "modifiers": ks.modifiers,
        "key": ks.key,
        "code": ks.code,
        "windowsVirtualKeyCode": ks.vk,
        "nativeVirtualKeyCode": ks.vk,
    })
    .to_string();
    let wv2 = wv.clone();
    crate::webview::call_cdp_method(wv, "Input.dispatchKeyEvent", &down.to_string(), move |_| {
        crate::webview::call_cdp_method(&wv2, "Input.dispatchKeyEvent", &up, move |r| {
            on_done(r.map(|_| ()));
        });
    });
}

pub(super) fn show_agent_visual(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    action: &str,
    label: &str,
    target: AgentTarget,
    ripple: bool,
) {
    let from = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        let from = tab.agent_cursor;
        tab.agent_cursor = target.at.or(from);
        tab.agent_visual_at = Some(Instant::now());
        from
    };
    let js = crate::agent::build_agent_visual_js(action, label, target.at, target.rect, ripple, from);
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

/// Puts the cursor back after the page it was on was replaced by another one.
pub(super) fn resume_agent_visual(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let found = {
        let st = state_rc.borrow();
        st.tabs
            .iter()
            .find(|t| t.id == tab_id)
            .filter(|t| {
                !st.agent_paused
                    && t.agent_accessible
                    && t.agent_visual_at.is_some_and(|at| {
                        at.elapsed().as_millis() < u128::from(crate::agent::AGENT_CURSOR_MS)
                    })
            })
            .and_then(|t| Some((t.webview.clone()?, t.agent_cursor)))
    };
    if let Some((wv, from)) = found {
        let js = crate::agent::build_agent_visual_js("", "", None, None, false, from);
        unsafe {
            let h = windows_core::HSTRING::from(js);
            let _ = wv.ExecuteScript(&h, None);
        }
    }
}

/// Whether the user can see the tab, alone or in split view.
pub(super) fn is_tab_on_screen(st: &AppState, tab_id: u64) -> bool {
    st.active_tab_id == tab_id
        || st.split_view.is_some_and(|sv| {
            let pair = [sv.left_tab_id, sv.right_tab_id];
            pair.contains(&tab_id) && pair.contains(&st.active_tab_id)
        })
}

/// Whether agents may use the tab, and whether the user paused them. Recorded flows also run in
/// tabs that no agent may use, so callers compare this with how it was.
fn agent_access(st: &AppState, tab_id: u64) -> (bool, bool) {
    let shared = st.tabs.iter().any(|t| t.id == tab_id && t.agent_accessible);
    (shared, st.agent_paused)
}

/// Lets a tab that is not on screen draw out of view, next to the window, and goes on once it has.
/// The engine drops clicks and keys, without an error, for a page that has not drawn yet.
fn wake_hidden_tab(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    go: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let (hidden, start, before) = {
        let mut st = state_rc.borrow_mut();
        let hidden = !is_tab_on_screen(&st, tab_id);
        let start = hidden
            && st
                .tabs
                .iter_mut()
                .find(|t| t.id == tab_id)
                .is_some_and(|t| t.agent_awake.replace(Instant::now()).is_none());
        (hidden, start, agent_access(&st, tab_id))
    };
    if !hidden {
        go(Ok(()));
        return;
    }
    if start {
        layout_webviews(state_rc);
        set_agent_focus(wv, true);
    }
    let js = "new Promise(r => { requestAnimationFrame(() => requestAnimationFrame(() => r(true))); setTimeout(() => r(false), 500); })";
    let state_rc = state_rc.clone();
    cdp_eval_json(wv, js, true, move |_| {
        let after = agent_access(&state_rc.borrow(), tab_id);
        go(if after == before { Ok(()) } else { Err("Stopped by the user.".to_string()) });
    });
}

pub(super) fn set_agent_focus(wv: &ICoreWebView2, on: bool) {
    let params = serde_json::json!({ "enabled": on }).to_string();
    crate::webview::call_cdp_method(wv, "Emulation.setFocusEmulationEnabled", &params, |_| {});
}

/// Leaves the page as it was before the agent worked in it.
pub(super) fn release_agent_tab(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    let (wv, awake) = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        tab.agent_visual_at = None;
        (tab.webview.clone(), tab.agent_awake.take().is_some())
    };
    if let Some(wv) = wv {
        if awake {
            set_agent_focus(&wv, false);
        }
        remove_agent_visual(&wv);
    }
    if awake {
        layout_webviews(state_rc);
    }
}

/// Releases every tab, once the agent is paused or gone.
pub(super) fn release_agent_tabs(state_rc: &Rc<RefCell<AppState>>) {
    let ids: Vec<u64> = {
        let st = state_rc.borrow();
        st.tabs.iter().filter(|t| t.agent_visual_at.is_some() || t.agent_awake.is_some()).map(|t| t.id).collect()
    };
    for id in ids {
        release_agent_tab(state_rc, id);
    }
}

/// Lets hidden tabs rest once the agent has left them alone for a while.
pub(super) fn rest_idle_agent_tabs(state_rc: &Rc<RefCell<AppState>>) {
    let idle: Vec<u64> = {
        let st = state_rc.borrow();
        st.tabs
            .iter()
            .filter(|t| {
                t.agent_awake.is_some_and(|at| {
                    at.elapsed().as_millis() > u128::from(crate::agent::AGENT_CURSOR_MS)
                })
            })
            .map(|t| t.id)
            .collect()
    };
    for id in idle {
        release_agent_tab(state_rc, id);
    }
}

/// The user gets this long without agent activity before a tab is shown to them again.
const AGENT_FOLLOW_PAUSE: std::time::Duration = std::time::Duration::from_secs(300);

/// Whether to bring the agent's tab to the front: when it starts working, and while the user keeps
/// watching. Someone who went to another tab stays there.
fn should_show_agent_tab(last: Option<(u64, std::time::Duration)>, active: u64) -> bool {
    last.is_none_or(|(tab, ago)| tab == active || ago > AGENT_FOLLOW_PAUSE)
}

/// Notes that the agent works in this tab, and shows the tab if that suits the user.
/// `show` overrides the choice.
pub(super) fn follow_agent_tab(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, show: Option<bool>) {
    let switch = {
        let mut st = state_rc.borrow_mut();
        let last = st.agent_last_tab.map(|(tab, at)| (tab, at.elapsed()));
        st.agent_last_tab = Some((tab_id, Instant::now()));
        let busy = st.browser_fullscreen
            || st.html_fullscreen_tab_id == Some(st.active_tab_id)
            || !matches!(st.overlay_mode, OverlayMode::Hidden | OverlayMode::TabPreview);
        st.active_tab_id != tab_id
            && show.unwrap_or_else(|| !busy && should_show_agent_tab(last, st.active_tab_id))
    };
    if switch {
        handle_event(state_rc, AppEvent::SwitchTab(tab_id));
    }
}

/// Waits `ms` if the user can see the tab, then goes on, unless they stopped the agent meanwhile.
fn pause_for_viewer(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    ms: u64,
    go: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let (watched, before) = {
        let st = state_rc.borrow();
        (
            is_tab_on_screen(&st, tab_id)
                && !unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(st.hwnd) }.as_bool(),
            agent_access(&st, tab_id),
        )
    };
    if !watched {
        go(Ok(()));
        return;
    }
    let js = format!("new Promise(r => setTimeout(() => r(true), {ms}))");
    let state_rc = state_rc.clone();
    cdp_eval_json(wv, &js, true, move |res| {
        let after = agent_access(&state_rc.borrow(), tab_id);
        go(match res {
            Err(_) => Err("The page changed before the action. Run snapshot again.".to_string()),
            Ok(_) if after != before => Err("Stopped by the user.".to_string()),
            Ok(_) => Ok(()),
        });
    });
}

/// Where an action happens on the page, for drawing it.
#[derive(Clone, Copy, Default)]
pub(super) struct AgentTarget {
    at: Option<(f64, f64)>,
    rect: Option<(f64, f64, f64, f64)>,
}

/// Scrolls the element into view and returns where it is and what it is called.
fn locate_agent_target<F>(wv: &ICoreWebView2, js: &str, on_done: F)
where
    F: FnOnce(Result<(AgentTarget, String), String>) + 'static,
{
    cdp_eval_json(wv, js, false, move |res| {
        on_done(res.and_then(|v| {
            if v.get("ok").and_then(|b| b.as_bool()) != Some(true) {
                let err = v.get("error").and_then(|e| e.as_str());
                return Err(err.unwrap_or("Target not found.").to_string());
            }
            let num = |k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
            let target = AgentTarget {
                at: Some((num("x"), num("y"))),
                rect: Some((num("rx"), num("ry"), num("rw"), num("rh"))),
            };
            let label = v.get("label").and_then(|s| s.as_str()).unwrap_or("");
            Ok((target, label.to_string()))
        }));
    });
}

/// Moves the cursor to the element and highlights it, so the user sees what is about to happen.
fn approach_agent_target(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    verb: &'static str,
    target_js: &str,
    go: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let state_rc = state_rc.clone();
    let wv_c = wv.clone();
    locate_agent_target(wv, target_js, move |res| match res {
        Ok((target, label)) => {
            show_agent_visual(&state_rc, &wv_c, tab_id, verb, &label, target, false);
            pause_for_viewer(&state_rc, &wv_c, tab_id, crate::agent::AGENT_GLIDE_MS + 40, go);
        }
        Err(e) => go(Err(e)),
    });
}

/// Sends the real mouse input for click, dblclick and hover.
fn run_agent_pointer(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    action: String,
    label: &str,
    target: AgentTarget,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    let (x, y) = target.at.unwrap_or_default();
    let is_hover = action == "hover";
    let clicks = if action == "dblclick" { 2 } else { 1 };
    show_agent_visual(state_rc, wv, tab_id, pointer_verb(&action), label, target, !is_hover);
    let finish = move |r: Result<(), String>| {
        on_done(r.map(|_| serde_json::json!({ "ok": true, "action": action, "x": x, "y": y })));
    };
    if is_hover {
        let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
        crate::webview::call_cdp_method(wv, "Input.dispatchMouseEvent", &mv, move |r| finish(r.map(|_| ())));
    } else {
        dispatch_cdp_click(wv, (x, y), clicks, Box::new(finish));
    }
}

fn pointer_verb(action: &str) -> &'static str {
    match action {
        "hover" => "Hovering",
        "dblclick" => "Double-clicking",
        _ => "Clicking",
    }
}

/// Presses Enter after text was entered, once the user had a moment to read it.
fn submit_agent_text(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    action: &'static str,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    let wv_c = wv.clone();
    pause_for_viewer(state_rc, wv, tab_id, 250, Box::new(move |res| match res {
        Ok(()) => dispatch_cdp_key(&wv_c, "Enter", Box::new(move |r| {
            on_done(r.map(|_| serde_json::json!({ "ok": true, "action": action, "submitted": true })));
        })),
        Err(e) => on_done(Err(e)),
    }));
}

pub(super) fn set_agent_visual_visible(wv: &ICoreWebView2, visible: bool) {
    let js = crate::agent::build_agent_visual_visibility_js(visible);
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

fn remove_agent_visual(wv: &ICoreWebView2) {
    let js = crate::agent::build_remove_agent_visual_js();
    unsafe {
        let h = windows_core::HSTRING::from(js);
        let _ = wv.ExecuteScript(&h, None);
    }
}

pub(super) fn run_agent_act(
    state_rc: &Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    params: serde_json::Value,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    if params.get("action").and_then(|v| v.as_str()) == Some("set_viewport") {
        run_awake_agent_act(state_rc, wv, tab_id, params, on_done);
        return;
    }
    let state_c = state_rc.clone();
    let wv_c = wv.clone();
    wake_hidden_tab(state_rc, &wv, tab_id, Box::new(move |res| match res {
        Ok(()) => run_awake_agent_act(&state_c, wv_c, tab_id, params, on_done),
        Err(e) => on_done(Err(e)),
    }));
}

fn run_awake_agent_act(
    state_rc: &Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    params: serde_json::Value,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    let action = params
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let ref_id = params.get("ref").and_then(|v| v.as_str()).map(str::to_string);
    let selector = params
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    match action.as_str() {
        "click" | "dblclick" | "hover" => {
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            if let (Some(x), Some(y)) = (
                params.get("x").and_then(|v| v.as_f64()),
                params.get("y").and_then(|v| v.as_f64()),
            ) {
                let target = AgentTarget { at: Some((x, y)), rect: None };
                show_agent_visual(state_rc, &wv, tab_id, pointer_verb(&action), "", target, false);
                pause_for_viewer(state_rc, &wv, tab_id, crate::agent::AGENT_GLIDE_MS + 40, Box::new(move |res| match res {
                    Ok(()) => run_agent_pointer(&state_c, &wv_c, tab_id, action, "", target, on_done),
                    Err(e) => on_done(Err(e)),
                }));
                return;
            }
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref());
            let js_c = js.clone();
            approach_agent_target(state_rc, &wv, tab_id, pointer_verb(&action), &js, Box::new(move |res| {
                if let Err(e) = res {
                    on_done(Err(e));
                    return;
                }
                // The page may have moved the element while the cursor was on its way.
                let wv_p = wv_c.clone();
                locate_agent_target(&wv_c, &js_c, move |res| match res {
                    Ok((target, label)) => {
                        run_agent_pointer(&state_c, &wv_p, tab_id, action, &label, target, on_done)
                    }
                    Err(e) => on_done(Err(e)),
                });
            }));
        }
        "fill" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref());
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            approach_agent_target(state_rc, &wv, tab_id, "Typing into", &js, Box::new(move |res| {
                if let Err(e) = res {
                    on_done(Err(e));
                    return;
                }
                let watched = is_tab_on_screen(&state_c.borrow(), tab_id);
                let js = crate::agent::build_fill_js(ref_id.as_deref(), selector.as_deref(), &text, watched);
                let wv_f = wv_c.clone();
                cdp_eval_json(&wv_c, &js, true, move |res| match res {
                    Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => {
                        if submit {
                            submit_agent_text(&state_c, &wv_f, tab_id, "fill", on_done);
                        } else {
                            on_done(Ok(serde_json::json!({ "ok": true, "action": "fill" })));
                        }
                    }
                    Ok(v) => on_done(Err(
                        v.get("error").and_then(|e| e.as_str()).unwrap_or("Fill failed.").to_string()
                    )),
                    Err(e) => on_done(Err(e)),
                });
            }));
        }
        "type" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            show_agent_visual(state_rc, &wv, tab_id, "Typing", "", AgentTarget::default(), false);
            let ins = serde_json::json!({ "text": text }).to_string();
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            crate::webview::call_cdp_method(&wv, "Input.insertText", &ins, move |r| {
                if let Err(e) = r {
                    on_done(Err(e));
                    return;
                }
                if submit {
                    submit_agent_text(&state_c, &wv_c, tab_id, "type", on_done);
                } else {
                    on_done(Ok(serde_json::json!({ "ok": true, "action": "type" })));
                }
            });
        }
        "press_key" => {
            let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("Enter");
            let key_lbl = key.to_string();
            show_agent_visual(state_rc, &wv, tab_id, "Pressing", &key_lbl, AgentTarget::default(), false);
            dispatch_cdp_key(&wv, key, Box::new(move |r| {
                on_done(r.map(|_| serde_json::json!({ "ok": true, "action": "press_key", "key": key_lbl })));
            }));
        }
        "scroll" => {
            let dx = params.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let dy = params.get("dy").and_then(|v| v.as_f64()).unwrap_or(500.0);
            show_agent_visual(state_rc, &wv, tab_id, "Scrolling", "", AgentTarget::default(), false);
            let js = format!("(() => {{ window.scrollBy({dx}, {dy}); return {{ ok: true, x: Math.round(window.scrollX), y: Math.round(window.scrollY) }}; }})()");
            cdp_eval_json(&wv, &js, false, on_done);
        }
        "select" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref());
            let wv_c = wv.clone();
            approach_agent_target(state_rc, &wv, tab_id, "Selecting in", &js, Box::new(move |res| {
                if let Err(e) = res {
                    on_done(Err(e));
                    return;
                }
                let js = crate::agent::build_select_js(ref_id.as_deref(), selector.as_deref(), &text);
                cdp_eval_json(&wv_c, &js, false, move |res| match res {
                    Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => on_done(Ok(v)),
                    Ok(v) => on_done(Err(
                        v.get("error").and_then(|e| e.as_str()).unwrap_or("Select failed.").to_string()
                    )),
                    Err(e) => on_done(Err(e)),
                });
            }));
        }
        "set_viewport" => {
            let w = params.get("width").and_then(|v| v.as_i64()).unwrap_or(1280).clamp(320, 3840) as i32;
            let h = params.get("height").and_then(|v| v.as_i64()).unwrap_or(800).clamp(240, 2160) as i32;
            let on_screen = {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.agent_viewport = (w, h);
                }
                is_tab_on_screen(&st, tab_id)
            };
            layout_webviews(state_rc);
            let mut res = serde_json::json!({ "ok": true, "width": w, "height": h });
            if on_screen {
                res["note"] = "The user has this tab on screen, so it keeps the window's size until they switch away. Open a tab with a viewport to test a size.".into();
            }
            on_done(Ok(res));
        }
        other => on_done(Err(format!("Unknown action '{other}'."))),
    }
}

pub(super) struct AgentBatchCtx {
    state_rc: Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    steps: Vec<serde_json::Value>,
    return_snapshot: bool,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
}

/// Why a running batch may no longer continue: the user can pause or revoke the agent at any time.
fn agent_batch_stop_reason(ctx: &AgentBatchCtx) -> Option<String> {
    {
        let st = ctx.state_rc.borrow();
        if !st.config.agent_enabled {
            return Some("AI Agent MCP server is disabled in Edgey Settings.".to_string());
        }
        if st.agent_paused {
            return Some("AI Agent is currently paused by the user.".to_string());
        }
        if st.config.agent_read_only {
            return Some("AI Agent mode is set to Read-Only.".to_string());
        }
    }
    get_agent_tab_webview(&ctx.state_rc, ctx.tab_id).err()
}

pub(super) fn run_agent_batch_step(ctx: AgentBatchCtx, idx: usize, mut results: Vec<serde_json::Value>) {
    if let Some(reason) = agent_batch_stop_reason(&ctx) {
        ctx.rpc.reply_err(format!("Batch stopped before step {idx}: {reason}"));
        return;
    }
    if idx >= ctx.steps.len() {
        if ctx.return_snapshot {
            let js = crate::agent::build_snapshot_js(true);
            let rpc = ctx.rpc;
            cdp_eval_json(&ctx.wv, &js, false, move |res| match res {
                Ok(val) => {
                    let snap = crate::agent::format_snapshot_text(&val, 16_000);
                    rpc.reply_ok(serde_json::json!({ "results": results, "snapshot": snap }));
                }
                Err(e) => rpc.reply_ok(serde_json::json!({ "results": results, "snapshot_error": e })),
            });
        } else {
            ctx.rpc.reply_ok(serde_json::json!({ "results": results }));
        }
        return;
    }

    let step = ctx.steps[idx].clone();
    let is_wait = step.get("wait_for").is_some()
        || step.get("action").and_then(|v| v.as_str()) == Some("wait_for");
    let state_rc = ctx.state_rc.clone();
    let wv = ctx.wv.clone();
    let tab_id = ctx.tab_id;
    let rpc_err = ctx.rpc.clone();

    let cb: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static> = Box::new(move |res| match res {
        Ok(val) => {
            results.push(val);
            run_agent_batch_step(ctx, idx + 1, results);
        }
        Err(err) => {
            rpc_err.reply_err(format!("Batch step {idx} failed: {err}"));
        }
    });

    if is_wait {
        let sel = step.get("selector").and_then(|v| v.as_str());
        let txt = step.get("text").and_then(|v| v.as_str());
        let timeout_ms = step.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000).clamp(200, 45_000);
        let js = crate::agent::build_wait_for_js(sel, txt, timeout_ms);
        cdp_eval_json(&wv, &js, true, move |res| match res {
            Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => cb(Ok(v)),
            Ok(v) => cb(Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("Wait failed").to_string())),
            Err(e) => cb(Err(e)),
        });
    } else {
        run_agent_act(&state_rc, wv, tab_id, step, cb);
    }
}

pub(super) fn handle_agent_rpc(state_rc: &Rc<RefCell<AppState>>, rpc: crate::agent::AgentRpcRequest) {
    let rpc = std::sync::Arc::new(rpc);
    let method = rpc.req.method.clone();
    let params = rpc.req.params.clone();

    let (enabled, read_only, allow_eval, allow_file_urls, paused) = {
        let st = state_rc.borrow();
        (
            st.config.agent_enabled,
            st.config.agent_read_only,
            st.config.agent_allow_eval,
            st.config.agent_allow_file_urls,
            st.agent_paused,
        )
    };

    if !enabled {
        rpc.reply_err("AI Agent MCP server is disabled in Edgey Settings.");
        return;
    }
    if paused {
        rpc.reply_err("AI Agent is currently paused by the user.");
        return;
    }

    let is_mutating = matches!(
        method.as_str(),
        "create_workspace" | "open_tab" | "close_tab" | "move_tab" | "navigate" | "act" | "batch" | "eval_js"
    );
    if read_only && is_mutating {
        rpc.reply_err(format!("Tool '{method}' is blocked because AI Agent mode is set to Read-Only."));
        return;
    }

    // A background tab the agent is working in is not idle.
    if let Some(id) = params.get("tab_id").and_then(|v| v.as_u64()) {
        let mut st = state_rc.borrow_mut();
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == id && t.agent_accessible) {
            mark_tab_used(tab);
        }
    }

    match method.as_str() {
        "list_workspaces" => {
            let ws_list: Vec<serde_json::Value> = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                st.workspaces
                    .iter()
                    .map(|w| {
                        let total = st.tabs.iter().filter(|t| t.workspace_id == w.id).count();
                        let agent = st
                            .tabs
                            .iter()
                            .filter(|t| t.workspace_id == w.id && t.agent_accessible)
                            .count();
                        serde_json::json!({
                            "id": w.id,
                            "name": w.name,
                            "active": w.id == st.active_workspace_id,
                            "isolated": w.isolated,
                            "tab_count": total,
                            "agent_tab_count": agent,
                        })
                    })
                    .collect()
            };
            rpc.reply_ok(serde_json::json!({ "workspaces": ws_list }));
        }
        "create_workspace" => {
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if name.is_empty() {
                rpc.reply_err("Workspace name must not be empty.");
                return;
            }
            let (id, created) = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                if let Some(existing) = st
                    .workspaces
                    .iter()
                    .find(|w| w.name.eq_ignore_ascii_case(&name))
                {
                    (existing.id, false)
                } else {
                    let ws = st.storage.create_workspace(&name);
                    st.workspaces = st.storage.list_workspaces();
                    (ws.id, true)
                }
            };
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            rpc.reply_ok(serde_json::json!({ "id": id, "name": name, "created": created }));
        }
        "list_tabs" => {
            let filter_ws = params.get("workspace").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
            let tabs_json: Vec<serde_json::Value> = {
                let st = state_rc.borrow();
                st.tabs
                    .iter()
                    .filter(|t| t.agent_accessible)
                    .filter(|t| {
                        let Some(f) = filter_ws else { return true };
                        if let Ok(fid) = f.parse::<i64>() {
                            if t.workspace_id == fid {
                                return true;
                            }
                        }
                        st.workspaces
                            .iter()
                            .find(|w| w.id == t.workspace_id)
                            .is_some_and(|w| w.name.eq_ignore_ascii_case(f))
                    })
                    .map(|t| {
                        let ws_name = st
                            .workspaces
                            .iter()
                            .find(|w| w.id == t.workspace_id)
                            .map(|w| w.name.clone())
                            .unwrap_or_else(|| "Main".to_string());
                        serde_json::json!({
                            "tab_id": t.id,
                            "workspace_id": t.workspace_id,
                            "workspace_name": ws_name,
                            "title": t.title,
                            "url": t.url,
                            "loading": t.is_loading,
                            "owned": t.agent_owned,
                            "viewport": { "width": t.agent_viewport.0, "height": t.agent_viewport.1 },
                        })
                    })
                    .collect()
            };
            rpc.reply_ok(serde_json::json!({ "tabs": tabs_json }));
        }
        "open_tab" => {
            let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let url = match crate::agent::validate_agent_url(raw_url, allow_file_urls) {
                Ok(u) => u,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let ws_spec = params.get("workspace").and_then(|v| v.as_str());
            let create_ws = params.get("create_workspace").and_then(|v| v.as_bool()).unwrap_or(false);
            // A page size only applies in the background.
            let show = params
                .get("activate")
                .and_then(|v| v.as_bool())
                .or_else(|| params.get("viewport").map(|_| false));
            let vp_w = params
                .pointer("/viewport/width")
                .and_then(|v| v.as_i64())
                .unwrap_or(crate::agent::DEFAULT_AGENT_VIEWPORT.0 as i64)
                .clamp(320, 3840) as i32;
            let vp_h = params
                .pointer("/viewport/height")
                .and_then(|v| v.as_i64())
                .unwrap_or(crate::agent::DEFAULT_AGENT_VIEWPORT.1 as i64)
                .clamp(240, 2160) as i32;

            let created = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                let (ws_id, ws_name) = match resolve_agent_workspace(&mut st, ws_spec, create_ws) {
                    Ok(pair) => pair,
                    Err(e) => {
                        drop(st);
                        rpc.reply_err(e);
                        return;
                    }
                };
                let id = next_tab_id_global();
                let title = default_title_for_url(&url);
                let mut tab = make_tab(id, ws_id, url.clone(), title, false);
                tab.agent_accessible = true;
                tab.agent_owned = true;
                tab.agent_viewport = (vp_w, vp_h);
                tab.agent_visual_at = Some(Instant::now());
                st.tabs.push(tab);
                st.pending_agent_tab_waits.push(PendingAgentTabWait {
                    tab_id: id,
                    rpc: rpc.clone(),
                    wait_for_load: true,
                    deadline: Instant::now() + std::time::Duration::from_secs(20),
                });
                (id, ws_name)
            };
            set_agent_status(state_rc, format!("Opening {}", extract_host(&url)));
            follow_agent_tab(state_rc, created.0, show);
            ensure_tab_loaded(state_rc, created.0);
            layout_webviews(state_rc);
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            save_session_now(state_rc);
        }
        "close_tab" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let allowed = state_rc
                .borrow()
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .map(|t| t.agent_accessible);
            match allowed {
                Some(true) => {
                    let watched = {
                        let st = state_rc.borrow();
                        st.active_tab_id == tab_id && st.agent_last_tab.is_some_and(|(t, _)| t == tab_id)
                    };
                    handle_event(state_rc, AppEvent::CloseTab(Some(tab_id)));
                    if watched {
                        // The user did not leave the agent's tab, so its next one is shown again.
                        let mut st = state_rc.borrow_mut();
                        st.agent_last_tab = Some((st.active_tab_id, Instant::now()));
                    }
                    rpc.reply_ok(serde_json::json!({ "ok": true, "closed_tab_id": tab_id }));
                }
                Some(false) => rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents.")),
                None => rpc.reply_err(format!("Tab {tab_id} not found.")),
            }
        }
        "move_tab" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let ws_spec = params.get("workspace").and_then(|v| v.as_str());
            let res = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                let target_ws = match resolve_agent_workspace(&mut st, ws_spec, false) {
                    Ok(pair) => pair,
                    Err(e) => {
                        drop(st);
                        rpc.reply_err(e);
                        return;
                    }
                };
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if !tab.agent_accessible {
                        Err(format!("Tab {tab_id} is not accessible to AI agents."))
                    } else {
                        tab.workspace_id = target_ws.0;
                        Ok(target_ws)
                    }
                } else {
                    Err(format!("Tab {tab_id} not found."))
                }
            };
            match res {
                Ok((ws_id, ws_name)) => {
                    let was_loaded = get_agent_tab_webview(state_rc, tab_id).is_ok();
                    rebind_tab_profile_if_needed(state_rc, tab_id);
                    if was_loaded {
                        // The agent keeps working in this tab, so recreate it in its new profile now.
                        ensure_tab_loaded(state_rc, tab_id);
                    }
                    push_chrome_state(state_rc);
                    broadcast_settings_state(state_rc);
                    save_session_now(state_rc);
                    rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "workspace_id": ws_id, "workspace_name": ws_name }));
                }
                Err(e) => rpc.reply_err(e),
            }
        }
        "navigate" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let url = match crate::agent::validate_agent_url(raw_url, allow_file_urls) {
                Ok(u) => u,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let wait_until = params.get("wait_until").and_then(|v| v.as_str()).unwrap_or("load");
            let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(20_000).clamp(500, 45_000);
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            follow_agent_tab(state_rc, tab_id, None);
            set_agent_status(state_rc, format!("Navigating {}", extract_host(&url)));
            show_agent_visual(state_rc, &wv, tab_id, "Navigating…", &extract_host(&url), AgentTarget::default(), false);
            if wait_until == "load" {
                state_rc.borrow_mut().pending_agent_nav_waits.push(PendingAgentNavWait {
                    tab_id,
                    rpc: rpc.clone(),
                    deadline: Instant::now() + std::time::Duration::from_millis(timeout_ms),
                });
            }
            if !crate::webview::navigate_tab(&wv, &url) {
                recover_single_tab(state_rc, tab_id, "agent navigate hit dead WebView2", false);
                rpc.reply_err("WebView2 instance died; recovering tab. Please retry.");
                return;
            }
            if wait_until != "load" {
                rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "url": url }));
            }
        }
        "wait_for" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let sel = params.get("selector").and_then(|v| v.as_str());
            let txt = params.get("text").and_then(|v| v.as_str());
            let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000).clamp(200, 45_000);
            if sel.is_none() && txt.is_none() {
                let idle_ms = params.get("network_idle_ms").and_then(|v| v.as_u64()).unwrap_or(500).clamp(100, 10_000);
                let idle_now = state_rc
                    .borrow()
                    .tabs
                    .iter()
                    .find(|t| t.id == tab_id)
                    .map(|t| t.agent_inflight_requests == 0 && t.agent_last_network_activity.elapsed().as_millis() as u64 >= idle_ms)
                    .unwrap_or(true);
                if idle_now {
                    rpc.reply_ok(serde_json::json!({ "ok": true, "network_idle": true }));
                } else {
                    let wait_js = format!("new Promise(r => setTimeout(() => r({{ ok: true, network_idle: true }}), {idle_ms}))");
                    cdp_eval_json(&wv, &wait_js, true, move |res| match res {
                        Ok(v) => rpc.reply_ok(v),
                        Err(e) => rpc.reply_err(e),
                    });
                }
                return;
            }
            let js = crate::agent::build_wait_for_js(sel, txt, timeout_ms);
            show_agent_visual(state_rc, &wv, tab_id, "Waiting…", "", AgentTarget::default(), false);
            cdp_eval_json(&wv, &js, true, move |res| match res {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => rpc.reply_ok(v),
                Ok(v) => rpc.reply_err(v.get("error").and_then(|e| e.as_str()).unwrap_or("Timed out.")),
                Err(e) => rpc.reply_err(e),
            });
        }
        "snapshot" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let interactive_only = params.get("interactive_only").and_then(|v| v.as_bool()).unwrap_or(true);
            let max_chars = params.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(16_000).clamp(500, 60_000) as usize;
            set_agent_status(state_rc, format!("Reading {}", extract_host(&url)));
            show_agent_visual(state_rc, &wv, tab_id, "Reading page", "", AgentTarget::default(), false);
            let js = crate::agent::build_snapshot_js(interactive_only);
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(val) => rpc.reply_ok(serde_json::Value::String(crate::agent::format_snapshot_text(&val, max_chars))),
                Err(e) => rpc.reply_err(e),
            });
        }
        "extract_markdown" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let max_chars = params.get("max_chars").and_then(|v| v.as_u64()).unwrap_or(24_000).clamp(500, 100_000) as usize;
            set_agent_status(state_rc, format!("Extracting {}", extract_host(&url)));
            show_agent_visual(state_rc, &wv, tab_id, "Extracting text", "", AgentTarget::default(), false);
            let js = crate::agent::build_extract_markdown_js(max_chars);
            cdp_eval_json(&wv, &js, false, move |res| match res {
                Ok(val) => rpc.reply_ok(val),
                Err(e) => rpc.reply_err(e),
            });
        }
        "screenshot" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, url, title) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let full_page = params.get("full_page").and_then(|v| v.as_bool()).unwrap_or(false);
            let quality = params.get("quality").and_then(|v| v.as_u64()).unwrap_or(75).clamp(20, 100);
            let annotate = params.get("annotate_refs").and_then(|v| v.as_bool()).unwrap_or(false);
            set_agent_status(state_rc, format!("Capturing {}", extract_host(&url)));

            let wv_c = wv.clone();
            wake_hidden_tab(state_rc, &wv, tab_id, Box::new(move |res| {
                if let Err(e) = res {
                    rpc.reply_err(e);
                    return;
                }
                let wv = wv_c;
                let cdp_params = serde_json::json!({
                    "format": "jpeg",
                    "quality": quality,
                    "captureBeyondViewport": full_page,
                })
                .to_string();

                if annotate {
                    let wv_cap = wv.clone();
                    let show_js = format!(
                        "(() => {{ {}; return true; }})()",
                        crate::agent::build_annotate_refs_js(true)
                    );
                    set_agent_visual_visible(&wv, false);
                    cdp_eval_json(&wv, &show_js, false, move |_| {
                        let wv_rm = wv_cap.clone();
                        crate::webview::call_cdp_method(&wv_cap, "Page.captureScreenshot", &cdp_params, move |res| {
                            let hide_js = crate::agent::build_annotate_refs_js(false);
                            cdp_eval_json(&wv_rm, &hide_js, false, |_| {});
                            set_agent_visual_visible(&wv_rm, true);
                            match res {
                                Ok(val) => {
                                    let b64 = val.get("data").and_then(|v| v.as_str()).unwrap_or("");
                                    rpc.reply_ok(serde_json::json!({
                                        "__image_base64": b64,
                                        "url": url,
                                        "title": title,
                                        "annotated": true
                                    }));
                                }
                                Err(e) => rpc.reply_err(e),
                            }
                        });
                    });
                } else {
                    let wv_restore = wv.clone();
                    set_agent_visual_visible(&wv, false);
                    crate::webview::call_cdp_method(&wv, "Page.captureScreenshot", &cdp_params, move |res| {
                        set_agent_visual_visible(&wv_restore, true);
                        match res {
                            Ok(val) => {
                                let b64 = val.get("data").and_then(|v| v.as_str()).unwrap_or("");
                                rpc.reply_ok(serde_json::json!({
                                    "__image_base64": b64,
                                    "url": url,
                                    "title": title,
                                }));
                            }
                            Err(e) => rpc.reply_err(e),
                        }
                    });
                }
            }));
        }
        "act" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let act_lbl = params.get("action").and_then(|v| v.as_str()).unwrap_or("act");
            if act_lbl != "set_viewport" {
                follow_agent_tab(state_rc, tab_id, None);
            }
            set_agent_status(state_rc, format!("Action: {act_lbl}"));
            run_agent_act(
                state_rc,
                wv,
                tab_id,
                params,
                Box::new(move |res| match res {
                    Ok(v) => rpc.reply_ok(v),
                    Err(e) => rpc.reply_err(e),
                }),
            );
        }
        "batch" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let steps = params
                .get("steps")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if steps.is_empty() {
                rpc.reply_err("Batch steps must not be empty.");
                return;
            }
            let return_snapshot = params.get("return_snapshot").and_then(|v| v.as_bool()).unwrap_or(false);
            follow_agent_tab(state_rc, tab_id, None);
            set_agent_status(state_rc, format!("Batch ({} steps)", steps.len()));
            run_agent_batch_step(
                AgentBatchCtx {
                    state_rc: state_rc.clone(),
                    wv,
                    tab_id,
                    steps,
                    return_snapshot,
                    rpc,
                },
                0,
                Vec::new(),
            );
        }
        "eval_js" => {
            if !allow_eval {
                rpc.reply_err("eval_js is disabled in Edgey AI Agent settings.");
                return;
            }
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let (wv, _, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let expr = params.get("expression").and_then(|v| v.as_str()).unwrap_or("");
            if expr.trim().is_empty() {
                rpc.reply_err("Expression must not be empty.");
                return;
            }
            cdp_eval_json(&wv, expr, true, move |res| match res {
                Ok(v) => rpc.reply_ok(serde_json::json!({ "result": v })),
                Err(e) => rpc.reply_err(e),
            });
        }
        "get_console_logs" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let level = params.get("level").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let clear = params.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
            let logs = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    rpc.reply_err(format!("Tab {tab_id} not found."));
                    return;
                };
                if !tab.agent_accessible {
                    rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents."));
                    return;
                }
                let out: Vec<_> = tab
                    .agent_console_logs
                    .iter()
                    .filter(|l| level.as_deref().is_none_or(|f| l.level.eq_ignore_ascii_case(f)))
                    .cloned()
                    .collect();
                if clear {
                    tab.agent_console_logs.clear();
                }
                out
            };
            rpc.reply_ok(serde_json::json!({ "logs": logs }));
        }
        "get_network_requests" => {
            let Some(tab_id) = params.get("tab_id").and_then(|v| v.as_u64()) else {
                rpc.reply_err("Missing tab_id.");
                return;
            };
            let filter = params.get("filter").and_then(|v| v.as_str()).map(|s| s.to_ascii_lowercase());
            let failed_only = params.get("failed_only").and_then(|v| v.as_bool()).unwrap_or(false);
            let clear = params.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
            let reqs = {
                let mut st = state_rc.borrow_mut();
                let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    rpc.reply_err(format!("Tab {tab_id} not found."));
                    return;
                };
                if !tab.agent_accessible {
                    rpc.reply_err(format!("Tab {tab_id} is not accessible to AI agents."));
                    return;
                }
                let out: Vec<_> = tab
                    .agent_network_requests
                    .iter()
                    .filter(|r| !failed_only || r.failed || r.status.is_some_and(|s| s >= 400))
                    .filter(|r| filter.as_deref().is_none_or(|f| r.url.to_ascii_lowercase().contains(f)))
                    .cloned()
                    .collect();
                if clear {
                    tab.agent_network_requests.clear();
                }
                out
            };
            rpc.reply_ok(serde_json::json!({ "requests": reqs }));
        }
        other => {
            rpc.reply_err(format!("Unknown MCP tool '{other}'."));
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_the_agent_tab_only_to_someone_watching() {
        let secs = std::time::Duration::from_secs;
        assert!(should_show_agent_tab(None, 1), "the agent starts");
        assert!(should_show_agent_tab(Some((1, secs(2))), 1), "the user watches its last tab");
        assert!(!should_show_agent_tab(Some((2, secs(2))), 1), "the user went elsewhere");
        assert!(should_show_agent_tab(Some((2, secs(301))), 1), "it starts again");
    }
}
