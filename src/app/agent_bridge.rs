use super::*;
use crate::agent::TargetUse;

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
    url: String,
    /// The navigation this waits for, once it has started. Others may still be ending.
    nav_id: Option<u64>,
    /// Going back or forward may stay within the page, and then nothing loads.
    history: bool,
    since: Instant,
}

type AgentDone = Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>;

/// What a `wait_for` waits for.
#[derive(Clone, PartialEq)]
enum AgentCondition {
    /// What the page looks at, see `waitFor` in `assets/agent.js`.
    Page(serde_json::Value),
    /// No requests for this many milliseconds.
    NetworkIdle(u64),
    Download,
    NewTab,
    Dialog,
}

/// A `wait_for` that goes on when the tab moves to another page.
pub struct AgentPageWait {
    id: u64,
    tab_id: u64,
    /// The first one that is met ends the wait.
    conditions: Vec<AgentCondition>,
    /// Whether the agent gave several, and has to know which one it was.
    any_of: bool,
    timeout_ms: u64,
    deadline: Instant,
    /// The page has to be watched from now on: it is a new one, or was not watched yet.
    again: bool,
    on_done: AgentDone,
}

/// An alert, confirm, prompt or "leave this page?" dialog.
#[derive(Clone)]
pub struct AgentDialog {
    kind: String,
    message: String,
    default_text: String,
}

impl AgentDialog {
    fn json(&self) -> serde_json::Value {
        serde_json::json!({ "type": self.kind, "message": self.message, "default_text": self.default_text })
    }

    fn describe(&self, tab_id: u64) -> String {
        let what = if self.kind == "beforeunload" {
            "a dialog that asks whether to leave the page".to_string()
        } else {
            let kind = &self.kind;
            let article = if kind == "alert" { "an" } else { "a" };
            format!("{article} {kind} dialog: \"{}\"", self.message)
        };
        format!("Tab {tab_id} shows {what}. Answer it with handle_dialog; the page stands still until then.")
    }
}

/// A call that works in a page. If a dialog opens there, the call can only be answered by hand.
pub struct AgentOpenCall {
    tab_id: u64,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    /// The results of a batch so far.
    results: Rc<RefCell<Vec<serde_json::Value>>>,
}

/// An action that is done, except that the tabs it opened may still be reported.
pub struct AgentSettling {
    id: u64,
    tab_id: u64,
    since: Instant,
    result: serde_json::Value,
    /// The address before the action.
    url: String,
    focused: Option<String>,
    on_done: AgentDone,
}

/// A tab that the user has for now, to do something that the agent can't.
#[derive(Clone)]
pub struct AgentHandover {
    pub app: String,
    pub message: String,
}

/// A `request_user` that waits for the user's answer.
pub struct AgentUserCall {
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
            st.agent_workspaces.insert(ws.id);
            return Ok((ws.id, ws.name));
        }
        return Err(format!("Failed to create workspace '{raw}'."));
    }
    Err(format!(
        "Workspace '{raw}' not found. Pass create_workspace: true to create it."
    ))
}

fn agent_tab_webview(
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

/// Why the agent may not see or use the tab right now, though it is one of its tabs.
fn agent_tab_closed_off(st: &AppState, tab: &Tab) -> Option<String> {
    if tab.agent_handover.is_some() {
        return Some(format!("The user has tab {} right now, because of request_user. Call request_user again to wait for them.", tab.id));
    }
    is_agent_site_blocked(st, tab).then(|| {
        format!("The user keeps AI apps off the site that tab {} shows. You can only navigate it elsewhere or close it.", tab.id)
    })
}

/// Whether the tab shows a site that the user keeps AI apps off.
fn is_agent_site_blocked(st: &AppState, tab: &Tab) -> bool {
    let sites = &st.config.agent_blocked_sites;
    !sites.is_empty()
        && (crate::agent::is_site_blocked(&tab.url, sites)
            // The address in `tab.url` arrives a moment later than the page itself.
            || tab.webview.as_ref().is_some_and(|wv| crate::agent::is_site_blocked(&crate::webview::live_source(wv), sites)))
}

/// The page of a tab that the agent may look at now.
pub(super) fn get_agent_tab_webview(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
) -> Result<(ICoreWebView2, String, String), String> {
    let found = agent_tab_webview(state_rc, tab_id)?;
    let st = state_rc.borrow();
    let tab = st.tabs.iter().find(|t| t.id == tab_id);
    match tab.and_then(|t| agent_tab_closed_off(&st, t)) {
        Some(reason) => Err(reason),
        None => Ok(found),
    }
}

/// Answers with something that came out of the page, unless the agent may not see the tab any more.
fn answer_from_page(
    state_rc: &Rc<RefCell<AppState>>,
    rpc: &crate::agent::AgentRpcRequest,
    tab_id: u64,
    res: Result<serde_json::Value, String>,
) {
    match get_agent_tab_webview(state_rc, tab_id).and(res) {
        Ok(v) => rpc.reply_ok(v),
        Err(e) => rpc.reply_err(e),
    }
}

/// Keeps the numbers of refs from being used again on the tab's next page.
fn note_agent_refs(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, answer: &serde_json::Value) {
    if let Some(next) = answer.get("next").and_then(|n| n.as_u64()) {
        if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.agent_next_ref = tab.agent_next_ref.max(next);
        }
    }
}

fn agent_next_ref(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) -> u64 {
    state_rc.borrow().tabs.iter().find(|t| t.id == tab_id).map_or(1, |t| t.agent_next_ref.max(1))
}

/// The size of the tab's page. A tab on screen has the window's size, not the one set for the agent.
fn agent_page_size(tab: &Tab) -> serde_json::Value {
    let (w, h) = tab
        .dev_state
        .effective_viewport_dims()
        .map(|(w, h, _, _)| (w as i32, h as i32))
        .or_else(|| crate::webview::page_size(tab.controller.as_ref()?))
        .unwrap_or(tab.agent_viewport);
    serde_json::json!({ "width": w, "height": h })
}

fn agent_tab_info(st: &AppState, tab_id: u64) -> Option<serde_json::Value> {
    let t = st.tabs.iter().find(|t| t.id == tab_id)?;
    let ws_name = st.workspaces.iter().find(|w| w.id == t.workspace_id).map_or("Main", |w| &w.name);
    let mut info = serde_json::json!({
        "tab_id": t.id,
        "workspace_id": t.workspace_id,
        "workspace_name": ws_name,
        "url": t.url,
        "title": t.title,
        "active": is_tab_on_screen(st, t.id),
        "access": if t.agent_view_only { "read_only" } else { "full" },
        "viewport": agent_page_size(t),
    });
    if agent_tab_closed_off(st, t).is_some() {
        info["access"] = if t.agent_handover.is_some() { "user" } else { "blocked" }.into();
        // An address can hold a one-time code, and a title someone's name.
        if let Some(fields) = info.as_object_mut() {
            fields.retain(|k, _| k != "url" && k != "title");
        }
    }
    Some(info)
}

/// Answers `open_tab`. `end` is how the first page loaded, or `None` if only the tab is there yet.
pub(super) fn resolve_pending_agent_tab_waits(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    end: Option<&crate::webview::NavEnd>,
) {
    // A new page view only knows the screen's scaling after a moment, so its first size can be off.
    if end.is_some() && state_rc.borrow().pending_agent_tab_waits.iter().any(|w| w.tab_id == tab_id) {
        layout_webviews(state_rc);
    }
    let (ready, info) = {
        let mut st = state_rc.borrow_mut();
        let Some(mut info) = agent_tab_info(&st, tab_id) else { return };
        if let Some(end) = end {
            if end.status > 0 {
                info["status"] = end.status.into();
            } else if let Some(error) = end.error {
                info["load_error"] = load_error_text(&st, tab_id, error).into();
            }
        }
        let (ready, keep): (Vec<_>, Vec<_>) = st
            .pending_agent_tab_waits
            .drain(..)
            .partition(|w| w.tab_id == tab_id && (end.is_some() || !w.wait_for_load));
        st.pending_agent_tab_waits = keep;
        (ready, info)
    };
    for w in ready {
        w.rpc.reply_ok(info.clone());
    }
}

/// Adds the engine's own code, such as `net::ERR_CONNECTION_REFUSED`, which says more.
fn load_error_text(st: &AppState, tab_id: u64, error: &str) -> String {
    let tab = st.tabs.iter().find(|t| t.id == tab_id);
    let page = tab.and_then(|t| t.agent_network_requests.iter().rev().find(|r| r.resource_type == "Document"));
    match page.filter(|r| r.failed && !r.error_text.is_empty()) {
        Some(r) => format!("{error} ({})", r.error_text),
        None => error.to_string(),
    }
}

/// Whether both addresses lead to the same place. Edgey may have made it HTTPS or cut tracking.
fn same_address(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) => a == b || (a.host_str() == b.host_str() && a.path() == b.path()),
        _ => a == b,
    }
}

/// Whether `to` is another place on the page `from`, which the engine goes to without loading.
fn is_jump_within_page(from: &str, to: &str) -> bool {
    match (url::Url::parse(from), url::Url::parse(to)) {
        (Ok(mut from), Ok(mut to)) if to.fragment().is_some() => {
            from.set_fragment(None);
            to.set_fragment(None);
            from == to
        }
        _ => false,
    }
}

/// Finds out which navigation a waiting `navigate` belongs to.
pub(super) fn agent_navigation_started(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, nav_id: u64, url: &str) {
    let mut st = state_rc.borrow_mut();
    for w in st.pending_agent_nav_waits.iter_mut().filter(|w| w.tab_id == tab_id) {
        // A page that sends the visitor on starts another navigation, which then is the one.
        if w.nav_id.is_some() || same_address(&w.url, url) {
            w.nav_id = Some(nav_id);
        }
    }
    if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
        tab.agent_inflight_requests.clear();
    }
}

/// Edgey goes to another address than the one asked for, such as the HTTPS one.
pub(super) fn retarget_agent_navigation(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, from: &str, to: &str) {
    let mut st = state_rc.borrow_mut();
    for w in st.pending_agent_nav_waits.iter_mut().filter(|w| w.tab_id == tab_id) {
        if same_address(&w.url, from) {
            w.url = to.to_string();
        }
    }
}

pub(super) fn resolve_pending_agent_nav_waits(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    end: &crate::webview::NavEnd,
) {
    let (ready, info, error) = {
        let mut st = state_rc.borrow_mut();
        let Some(mut info) = agent_tab_info(&st, tab_id) else { return };
        if end.status > 0 {
            info["status"] = end.status.into();
        }
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.agent_dialog = None;
        }
        // An error page of the site, such as 404 or 500, is a page.
        let error = end.error.filter(|_| end.status < 400).map(|e| format!("did not load: {}.", load_error_text(&st, tab_id, e)));
        let blocked = st.tabs.iter().any(|t| t.id == tab_id && is_agent_site_blocked(&st, t));
        let error = error.or_else(|| blocked.then(|| "led to a site that the user keeps AI apps off.".to_string()));
        let (ready, keep): (Vec<_>, Vec<_>) = st
            .pending_agent_nav_waits
            .drain(..)
            .partition(|w| w.tab_id == tab_id && w.nav_id == Some(end.id));
        st.pending_agent_nav_waits = keep;
        (ready, info, error)
    };
    for w in ready {
        match &error {
            Some(error) => w.rpc.reply_err(format!("{} {error}", w.url)),
            None => w.rpc.reply_ok(info.clone()),
        }
    }
}

/// Whether tabs that this tab's page opens are the agent's. In a tab the user shared, only those
/// that the agent's own action opened.
pub(super) fn opens_tabs_for_agent(tab: &Tab) -> bool {
    tab.agent_accessible
        // What the user opens during a login, such as another site's sign-in window, is theirs.
        && tab.agent_handover.is_none()
        && (tab.agent_owned || tab.agent_acted_at.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(5)))
}

/// Tells the agent that Edgey stopped a pop-up or an address.
pub(super) fn agent_popup_blocked(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, url: &str) {
    let stopped = {
        let mut st = state_rc.borrow_mut();
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id && t.agent_accessible) {
            if tab.agent_opened.len() < 10 {
                tab.agent_opened.push(serde_json::json!({ "blocked": url }));
            }
        }
        let (stopped, keep): (Vec<_>, Vec<_>) = st
            .pending_agent_nav_waits
            .drain(..)
            .partition(|w| w.tab_id == tab_id && w.nav_id.is_none() && same_address(&w.url, url));
        st.pending_agent_nav_waits = keep;
        stopped
    };
    for w in stopped {
        w.rpc.reply_err(format!("Edgey's ad blocker stopped {}.", w.url));
    }
}

fn next_agent_id(st: &mut AppState) -> u64 {
    st.agent_next_id += 1;
    st.agent_next_id
}

/// Answers an action once the tabs it opened are known. They are reported right after it.
fn finish_agent_input(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    url: String,
    res: Result<serde_json::Value, String>,
    on_done: AgentDone,
) {
    let result = match res {
        Ok(v) => v,
        Err(e) => return on_done(Err(e)),
    };
    let (id, hwnd) = {
        let mut st = state_rc.borrow_mut();
        let id = next_agent_id(&mut st);
        st.agent_settling.push(AgentSettling { id, tab_id, since: Instant::now(), result, url, focused: None, on_done });
        (id, st.hwnd)
    };
    let state_c = state_rc.clone();
    cdp_eval_json(wv, &crate::agent::build_settled_js(), true, move |res| {
        if let Some(s) = state_c.borrow_mut().agent_settling.iter_mut().find(|s| s.id == id) {
            s.focused = res.ok().and_then(|v| v.get("focused")?.as_str().map(str::to_string));
        }
        enqueue_event_for(hwnd, AppEvent::AgentInputSettled { id });
    });
}

pub(super) fn agent_input_settled(state_rc: &Rc<RefCell<AppState>>, id: u64) {
    let (mut done, opened) = {
        let mut st = state_rc.borrow_mut();
        let Some(i) = st.agent_settling.iter().position(|s| s.id == id) else { return };
        let mut done = st.agent_settling.remove(i);
        let tab = st.tabs.iter_mut().find(|t| t.id == done.tab_id);
        let opened = tab.map(|t| std::mem::take(&mut t.agent_opened)).unwrap_or_default();
        if let Some(tab) = st.tabs.iter().find(|t| t.id == done.tab_id) {
            let now = tab.webview.as_ref().map(crate::webview::live_source).unwrap_or_default();
            if let Some(reason) = agent_tab_closed_off(&st, tab) {
                done.result["note"] = reason.into();
            } else {
                if now != done.url && !now.is_empty() {
                    done.result["url"] = now.into();
                }
                if let Some(focused) = &done.focused {
                    done.result["focused"] = focused.as_str().into();
                }
            }
        }
        (done, opened)
    };
    let (blocked, opened): (Vec<_>, Vec<_>) = opened.into_iter().partition(|o| o.get("blocked").is_some());
    if !opened.is_empty() {
        if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == done.tab_id) {
            tab.agent_opened_told.extend(opened.iter().cloned());
        }
        done.result["opened_tabs"] = opened.into();
    }
    if !blocked.is_empty() {
        done.result["blocked_popups"] = blocked.iter().map(|b| b["blocked"].clone()).collect();
    }
    (done.on_done)(Ok(done.result));
}

fn agent_condition(params: &serde_json::Value, index: usize) -> AgentCondition {
    let on = |k: &str| params.get(k).and_then(|v| v.as_bool()) == Some(true);
    if let Some(ms) = params.get("network_idle_ms").and_then(|v| v.as_u64()) {
        AgentCondition::NetworkIdle(ms.clamp(100, 10_000))
    } else if on("download") {
        AgentCondition::Download
    } else if on("new_tab") {
        AgentCondition::NewTab
    } else if on("dialog") {
        AgentCondition::Dialog
    } else {
        let mut page = params.clone();
        page["index"] = index.into();
        AgentCondition::Page(page)
    }
}

/// The conditions of a `wait_for`, and whether it can end at any one of several.
fn agent_conditions(params: &serde_json::Value) -> (Vec<AgentCondition>, bool) {
    match params.get("any_of").and_then(|a| a.as_array()) {
        Some(list) => (list.iter().enumerate().map(|(i, c)| agent_condition(c, i)).collect(), true),
        None => (vec![agent_condition(params, 0)], false),
    }
}

fn start_agent_wait(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    params: &serde_json::Value,
    on_done: AgentDone,
) {
    let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(10_000).clamp(200, 45_000);
    let (conditions, any_of) = agent_conditions(params);
    let id = {
        let mut st = state_rc.borrow_mut();
        let id = next_agent_id(&mut st);
        st.agent_page_waits.push(AgentPageWait {
            id,
            tab_id,
            conditions,
            any_of,
            timeout_ms,
            deadline: Instant::now() + std::time::Duration::from_millis(timeout_ms),
            again: true,
            on_done,
        });
        id
    };
    check_agent_wait(state_rc, id);
}

/// What a finished download, or one that needs the user, looks like to the agent.
fn agent_download_info(d: &DownloadItem) -> serde_json::Value {
    let status = match d.status.as_str() {
        "Complete" => "complete",
        "Paused" => "paused",
        crate::download_menu::UNCONFIRMED => "needs_user",
        s if crate::download_menu::is_failed(s) => "failed",
        _ => "downloading",
    };
    let mut info = serde_json::json!({
        "filename": d.filename,
        "path": d.path,
        "source_url": d.source_url,
        "status": status,
        "received_bytes": d.received_bytes,
        "total_bytes": d.total_bytes,
    });
    if let Some((tab, _)) = d.agent_tab {
        info["tab_id"] = tab.into();
    }
    if !d.error.is_empty() {
        info["error"] = d.error.into();
    }
    if status == "needs_user" {
        info["note"] = "Windows holds this file back as possibly unsafe. Only the user can keep it, in Edgey's downloads.".into();
    }
    info
}

/// The next download of the tab, or of a tab it opened, that is over and was not reported yet.
fn take_agent_download(st: &mut AppState, tab_id: u64) -> Option<serde_json::Value> {
    let d = st.downloads.iter_mut().rev().find(|d| {
        !d.agent_told
            && d.agent_tab.is_some_and(|(tab, opener)| tab == tab_id || opener == Some(tab_id))
            && !crate::download_menu::is_running(&d.status)
            && d.status != "Paused"
    })?;
    d.agent_told = true;
    Some(agent_download_info(d))
}

/// Whether the browser itself already sees that a condition is met, and what to answer then.
fn agent_condition_met(st: &mut AppState, tab_id: u64, condition: &AgentCondition) -> Option<serde_json::Value> {
    if *condition == AgentCondition::Download {
        return take_agent_download(st, tab_id).map(|d| serde_json::json!({ "ok": d["status"] == "complete", "download": d }));
    }
    let open_tabs: Vec<u64> = st.tabs.iter().map(|t| t.id).collect();
    let tab = st.tabs.iter_mut().find(|t| t.id == tab_id)?;
    match condition {
        AgentCondition::NetworkIdle(quiet_ms) => {
            let open = tab.agent_inflight_requests.values().any(|at| at.elapsed() < AGENT_LONG_REQUEST);
            let quiet = tab.agent_last_network_activity.elapsed().as_millis() as u64 >= *quiet_ms;
            (!open && quiet).then(|| serde_json::json!({ "ok": true, "network_idle": true }))
        }
        AgentCondition::NewTab => {
            let (mut opened, keep): (Vec<_>, Vec<_>) =
                std::mem::take(&mut tab.agent_opened).into_iter().partition(|o| o.get("tab_id").is_some());
            tab.agent_opened = keep;
            opened.splice(0..0, std::mem::take(&mut tab.agent_opened_told));
            opened.retain(|o| o["tab_id"].as_u64().is_some_and(|id| open_tabs.contains(&id)));
            (!opened.is_empty()).then(|| serde_json::json!({ "ok": true, "opened_tabs": opened }))
        }
        AgentCondition::Dialog => {
            tab.agent_dialog.as_ref().map(|d| serde_json::json!({ "ok": true, "dialog": d.json() }))
        }
        AgentCondition::Page(_) | AgentCondition::Download => None,
    }
}

/// Why a wait ran out of time, with what is known about it.
fn agent_wait_timeout(st: &AppState, w: &AgentPageWait) -> String {
    let mut e = format!("Timed out: the condition was not met within {}ms.", w.timeout_ms);
    if w.conditions.contains(&AgentCondition::Download) {
        let running = st.downloads.iter().find(|d| {
            !d.agent_told && d.agent_tab.is_some_and(|(tab, opener)| tab == w.tab_id || opener == Some(w.tab_id))
        });
        e += &match running {
            Some(d) => format!(" {} is still at {} of {} bytes. Call wait_for again to keep waiting.", d.filename, d.received_bytes, d.total_bytes),
            None => " No download has started in this tab.".to_string(),
        };
    }
    e
}

fn end_agent_wait(state_rc: &Rc<RefCell<AppState>>, id: u64, res: Result<serde_json::Value, String>) {
    let wait = {
        let mut st = state_rc.borrow_mut();
        let Some(i) = st.agent_page_waits.iter().position(|w| w.id == id) else { return };
        st.agent_page_waits.remove(i)
    };
    (wait.on_done)(res);
}

/// Requests that have been open for this long are streams, which never end.
const AGENT_LONG_REQUEST: std::time::Duration = std::time::Duration::from_secs(5);

/// Looks whether a `wait_for` is over, and otherwise has the page watched.
fn check_agent_wait(state_rc: &Rc<RefCell<AppState>>, id: u64) {
    let (conditions, any_of, tab_id, left, watch) = {
        let mut st = state_rc.borrow_mut();
        let Some(w) = st.agent_page_waits.iter_mut().find(|w| w.id == id) else { return };
        let left = w.deadline.saturating_duration_since(Instant::now()).as_millis() as u64;
        (w.conditions.clone(), w.any_of, w.tab_id, left, std::mem::take(&mut w.again))
    };
    let wv = match get_agent_tab_webview(state_rc, tab_id) {
        Ok((wv, _, _)) => wv,
        Err(e) => return end_agent_wait(state_rc, id, Err(e)),
    };
    for (i, c) in conditions.iter().enumerate() {
        let met = agent_condition_met(&mut state_rc.borrow_mut(), tab_id, c);
        if let Some(mut v) = met {
            if any_of {
                v["matched"] = i.into();
            }
            return end_agent_wait(state_rc, id, Ok(v));
        }
    }
    let on_page: Vec<_> = conditions
        .into_iter()
        .filter_map(|c| if let AgentCondition::Page(p) = c { Some(p) } else { None })
        .collect();
    if on_page.is_empty() || !watch {
        return;
    }
    let state_c = state_rc.clone();
    cdp_eval_json(&wv, &crate::agent::build_wait_for_js(&on_page, left.max(50)), true, move |res| match res {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => {
            // The page may be another one by now, which the agent may not see.
            let res = get_agent_tab_webview(&state_c, tab_id).map(|(wv, _, _)| {
                let mut out = serde_json::json!({ "ok": true, "url": crate::webview::live_source(&wv) });
                if any_of {
                    out["matched"] = v["matched"].clone();
                }
                out
            });
            end_agent_wait(&state_c, id, res);
        }
        Ok(v) if v.get("bad_selector").is_some() => {
            let e = v.get("error").and_then(|e| e.as_str()).unwrap_or("Not a valid CSS selector.");
            end_agent_wait(&state_c, id, Err(e.to_string()));
        }
        // Time is up, or the page is gone. The next tick tells which.
        _ => {
            if let Some(w) = state_c.borrow_mut().agent_page_waits.iter_mut().find(|w| w.id == id) {
                w.again = true;
            }
        }
    });
}

/// Goes on with the waits whose page is gone, and ends those whose time is up.
fn tick_agent_waits(state_rc: &Rc<RefCell<AppState>>) {
    let now = Instant::now();
    let (all, settled): (Vec<_>, Vec<_>) = {
        let st = state_rc.borrow();
        (
            st.agent_page_waits.iter().map(|w| w.id).collect(),
            // A page that closed itself never answers.
            st.agent_settling.iter().filter(|s| s.since.elapsed().as_millis() > 1000).map(|s| s.id).collect(),
        )
    };
    for id in all {
        check_agent_wait(state_rc, id);
        let over = {
            let st = state_rc.borrow();
            let wait = st.agent_page_waits.iter().find(|w| w.id == id && now >= w.deadline);
            wait.map(|w| agent_wait_timeout(&st, w))
        };
        if let Some(e) = over {
            end_agent_wait(state_rc, id, Err(e));
        }
    }
    for id in settled {
        agent_input_settled(state_rc, id);
    }
}

fn agent_dialog(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) -> Option<AgentDialog> {
    state_rc.borrow().tabs.iter().find(|t| t.id == tab_id)?.agent_dialog.clone()
}

/// A dialog stops the page, so the calls that work in it have to be answered now.
fn agent_dialog_opened(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, dialog: AgentDialog) {
    let waits: Vec<u64> = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else { return };
        tab.agent_dialog = Some(dialog.clone());
        let waits = st.agent_page_waits.iter();
        waits.filter(|w| w.tab_id == tab_id && w.conditions.contains(&AgentCondition::Dialog)).map(|w| w.id).collect()
    };
    for id in waits {
        check_agent_wait(state_rc, id);
    }
    let (calls, opens, info, sent) = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else { return };
        let sent = tab.agent_input_sent;
        let (calls, keep): (Vec<_>, Vec<_>) = st.agent_open_calls.drain(..).partition(|c| c.tab_id == tab_id);
        st.agent_open_calls = keep;
        st.pending_agent_nav_waits.retain(|w| w.tab_id != tab_id);
        let (opens, keep): (Vec<_>, Vec<_>) = st.pending_agent_tab_waits.drain(..).partition(|w| w.tab_id == tab_id);
        st.pending_agent_tab_waits = keep;
        (calls, opens, agent_tab_info(&st, tab_id).unwrap_or_default(), sent)
    };
    let note = "Answer the dialog with handle_dialog. The page stands still until then.";
    let with_dialog = |mut v: serde_json::Value| {
        v["dialog"] = dialog.json();
        v["note"] = note.into();
        v
    };
    for w in opens {
        w.rpc.reply_ok(with_dialog(info.clone()));
    }
    for c in calls {
        match c.rpc.req.method.as_str() {
            "act" if sent => {
                let action = c.rpc.req.params.get("action").cloned().unwrap_or_default();
                c.rpc.reply_ok(with_dialog(serde_json::json!({ "ok": true, "action": action })));
            }
            "batch" => {
                let results = c.results.borrow().clone();
                c.rpc.reply_ok(with_dialog(serde_json::json!({ "stopped_at_step": results.len(), "results": results })));
            }
            "navigate" if dialog.kind != "beforeunload" => c.rpc.reply_ok(with_dialog(info.clone())),
            _ => c.rpc.reply_err(dialog.describe(tab_id)),
        }
    }
}

/// Notes that the input of an action goes to the page now.
fn mark_agent_input(state_rc: &Rc<RefCell<AppState>>, tab_id: u64) {
    if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
        tab.agent_input_sent = true;
    }
}

pub(super) fn expire_agent_waits(state_rc: &Rc<RefCell<AppState>>) {
    tick_agent_waits(state_rc);
    tick_agent_user_calls(state_rc);
    let now = Instant::now();
    let arrived: Vec<_> = {
        let mut st = state_rc.borrow_mut();
        let waits = std::mem::take(&mut st.pending_agent_nav_waits);
        let (there, keep): (Vec<_>, Vec<_>) = waits.into_iter().partition(|w| {
            w.history
                && w.nav_id.is_none()
                && w.since.elapsed().as_millis() > 400
                && st.tabs.iter().find(|t| t.id == w.tab_id).is_some_and(|t| {
                    !t.is_loading && t.webview.as_ref().is_some_and(|wv| crate::webview::live_source(wv) == w.url)
                })
        });
        st.pending_agent_nav_waits = keep;
        there.into_iter().map(|w| (agent_tab_info(&st, w.tab_id).unwrap_or_default(), w.rpc)).collect()
    };
    for (info, rpc) in arrived {
        rpc.reply_ok(info);
    }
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
        w.rpc.reply_err(format!("Timed out waiting for {} to load in tab {}. It may still be loading.", w.url, w.tab_id));
    }
}

pub(super) fn handle_agent_cdp_event(
    state_rc: &Rc<RefCell<AppState>>,
    tab_id: u64,
    event: &'static str,
    payload: serde_json::Value,
) {
    let text = |k: &str| payload.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    if event == "Page.javascriptDialogOpening" {
        let dialog = AgentDialog { kind: text("type"), message: text("message"), default_text: text("defaultPrompt") };
        agent_dialog_opened(state_rc, tab_id, dialog);
        return;
    }
    if event == "Input.dragIntercepted" {
        if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.agent_drag = payload.get("data").cloned();
        }
        return;
    }
    // What happens while the user has the tab, such as a login, is not for the agent.
    let private = {
        let st = state_rc.borrow();
        let tab = st.tabs.iter().find(|t| t.id == tab_id);
        tab.is_some_and(|t| agent_tab_closed_off(&st, t).is_some())
    };
    if private && event != "Page.javascriptDialogClosed" {
        return;
    }
    if event == "Runtime.consoleAPICalled" {
        log_agent_console(state_rc, tab_id, &payload);
        return;
    }
    let mut st = state_rc.borrow_mut();
    let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else {
        return;
    };
    let ts = crate::agent::now_epoch_ms();
    match event {
        "Page.javascriptDialogClosed" => tab.agent_dialog = None,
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
                page: tab.url.clone(),
                timestamp_ms: ts,
                seq: 0,
            });
        }
        "Network.requestWillBeSent" => {
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload
                .get("requestId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            tab.agent_inflight_requests.insert(req_id.clone(), Instant::now());
            let page = payload.get("documentURL").and_then(|v| v.as_str()).unwrap_or(&tab.url).to_string();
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
                page,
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
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            tab.agent_inflight_requests.remove(req_id);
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
            tab.agent_last_network_activity = Instant::now();
            let req_id = payload.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
            tab.agent_inflight_requests.remove(req_id);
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

/// A logged value as text, from what the event says about it.
fn console_arg_text(arg: &serde_json::Value) -> String {
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|v| v.as_str()).map(str::to_string);
    if let Some(v) = arg.get("value") {
        return v.as_str().map_or_else(|| v.to_string(), str::to_string);
    }
    let name = text(arg, "description")
        .or_else(|| text(arg, "unserializableValue"))
        .or_else(|| text(arg, "type"))
        .unwrap_or_else(|| "undefined".to_string());
    let Some(props) = arg.pointer("/preview/properties").and_then(|v| v.as_array()).filter(|_| is_plain_object(arg)) else {
        return name;
    };
    let is_list = arg.get("subtype").and_then(|v| v.as_str()) == Some("array");
    let parts: Vec<String> = props
        .iter()
        .map(|p| {
            let value = text(p, "value").unwrap_or_default();
            if is_list { value } else { format!("{}: {value}", text(p, "name").unwrap_or_default()) }
        })
        .collect();
    if is_list { format!("[{}]", parts.join(", ")) } else { format!("{{{}}}", parts.join(", ")) }
}

/// Objects and lists, whose contents say more than their description.
fn is_plain_object(arg: &serde_json::Value) -> bool {
    arg.get("type").and_then(|v| v.as_str()) == Some("object")
        && matches!(arg.get("subtype").and_then(|v| v.as_str()), None | Some("array" | "map" | "set"))
}

/// Keeps what the page logged. The contents of objects are read from the page and follow a moment later.
fn log_agent_console(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, payload: &serde_json::Value) {
    let empty = Vec::new();
    let args = payload.get("args").and_then(|v| v.as_array()).unwrap_or(&empty);
    let parts: Vec<String> = args.iter().map(console_arg_text).collect();
    let (seq, wv) = {
        let mut st = state_rc.borrow_mut();
        let seq = next_agent_id(&mut st);
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else { return };
        if tab.agent_console_logs.len() >= crate::agent::AGENT_LOG_CAP {
            tab.agent_console_logs.pop_front();
        }
        tab.agent_console_logs.push_back(crate::agent::AgentConsoleEntry {
            level: payload.get("type").and_then(|v| v.as_str()).unwrap_or("log").to_string(),
            text: parts.join(" "),
            page: tab.url.clone(),
            timestamp_ms: crate::agent::now_epoch_ms(),
            seq,
        });
        (seq, tab.webview.clone())
    };
    let Some(wv) = wv else { return };
    let parts = Rc::new(RefCell::new(parts));
    for (i, arg) in args.iter().enumerate().filter(|(_, a)| is_plain_object(a)).take(10) {
        let Some(object_id) = arg.get("objectId").and_then(|v| v.as_str()) else { continue };
        let (state_c, parts) = (state_rc.clone(), parts.clone());
        read_page_object(&wv, object_id, true, move |res| {
            let Ok(value) = res else { return };
            let mut text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
            if text.len() > 2000 {
                text = text.chars().take(2000).chain(['…']).collect();
            }
            parts.borrow_mut()[i] = text;
            let mut st = state_c.borrow_mut();
            let tab = st.tabs.iter_mut().find(|t| t.id == tab_id);
            if let Some(entry) = tab.and_then(|t| t.agent_console_logs.iter_mut().rev().find(|e| e.seq == seq)) {
                entry.text = parts.borrow().join(" ");
            }
        });
    }
}

/// Copies an object out of the page, and lets go of it there.
fn read_page_object<F>(wv: &ICoreWebView2, object_id: &str, safe: bool, on_done: F)
where
    F: FnOnce(Result<serde_json::Value, String>) + 'static,
{
    let params = serde_json::json!({
        "objectId": object_id,
        "functionDeclaration": crate::agent::build_plain_value_js(safe),
        "returnByValue": true,
    })
    .to_string();
    let release = serde_json::json!({ "objectId": object_id }).to_string();
    let wv_c = wv.clone();
    crate::webview::call_cdp_method(wv, "Runtime.callFunctionOn", &params, move |res| {
        crate::webview::call_cdp_method(&wv_c, "Runtime.releaseObject", &release, |_| {});
        on_done(res.map_err(|_| PAGE_GONE.to_string()).and_then(|v| match v.get("exceptionDetails") {
            Some(ex) => Err(exception_text(ex)),
            None => Ok(v.pointer("/result/value").cloned().unwrap_or_default()),
        }));
    });
}

/// The engine's own message for this names random causes.
const PAGE_GONE: &str = "The page changed or closed before it answered. Try again.";

fn exception_text(details: &serde_json::Value) -> String {
    details
        .pointer("/exception/description")
        .or_else(|| details.pointer("/exception/value"))
        .or_else(|| details.get("text"))
        .and_then(|v| v.as_str())
        .unwrap_or("JavaScript exception")
        .to_string()
}

/// Runs the agent's own script. Tries it again in the way that allows `await` or `return` outside
/// a function if the engine refuses the script for that; it has not run then.
fn eval_agent_js(wv: &ICoreWebView2, expr: String, top_level: bool, on_done: AgentDone) {
    let params = serde_json::json!({
        "expression": expr,
        "awaitPromise": true,
        "userGesture": true,
        "replMode": top_level,
    })
    .to_string();
    let wv_c = wv.clone();
    crate::webview::call_cdp_method(wv, "Runtime.evaluate", &params, move |res| {
        let val = match res {
            Ok(v) => v,
            Err(_) => return on_done(Err(PAGE_GONE.to_string())),
        };
        if let Some(ex) = val.get("exceptionDetails") {
            let error = exception_text(ex);
            if !top_level && error.starts_with("SyntaxError: ") {
                if error.contains("await is only valid") {
                    return eval_agent_js(&wv_c, expr, true, on_done);
                }
                if error.contains("Illegal return statement") {
                    return eval_agent_js(&wv_c, format!("(async () => {{\n{expr}\n}})()"), false, on_done);
                }
            }
            return on_done(Err(error));
        }
        let result = val.get("result").cloned().unwrap_or_default();
        match result.get("objectId").and_then(|v| v.as_str()) {
            Some(id) => read_page_object(&wv_c, id, false, on_done),
            None => on_done(Ok(["value", "unserializableValue", "description"]
                .iter()
                .find_map(|k| result.get(*k).cloned())
                .unwrap_or_default())),
        }
    });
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
                on_done(Err(exception_text(ex)));
                return;
            }
            let out = val
                .pointer("/result/value")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            on_done(Ok(out));
        }
        Err(_) => on_done(Err(PAGE_GONE.to_string())),
    });
}

/// How a click is made: how often, with which button and with which keys held.
#[derive(Clone, Copy)]
struct ClickKind {
    clicks: i32,
    button: &'static str,
    modifiers: i32,
}

/// Clicks with real mouse input.
fn dispatch_cdp_click(
    wv: &ICoreWebView2,
    (x, y): (f64, f64),
    kind: ClickKind,
    on_done: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let ClickKind { clicks, button, modifiers } = kind;
    let event = move |kind: &str| {
        serde_json::json!({ "type": kind, "x": x, "y": y, "button": button, "clickCount": clicks, "modifiers": modifiers })
            .to_string()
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

/// The events for pressing and letting go of a key.
fn key_events(ks: &crate::agent::KeySpec) -> [serde_json::Value; 2] {
    let event = |kind: &str| {
        serde_json::json!({
            "type": kind,
            "modifiers": ks.modifiers,
            "key": ks.key,
            "code": ks.code,
            "windowsVirtualKeyCode": ks.vk,
            "nativeVirtualKeyCode": ks.vk,
        })
    };
    let mut down = event(if ks.text.is_some() { "keyDown" } else { "rawKeyDown" });
    if let Some(ref txt) = ks.text {
        down["text"] = serde_json::Value::String(txt.clone());
    }
    [down, event("keyUp")]
}

pub(super) fn dispatch_cdp_key(wv: &ICoreWebView2, spec: &str, on_done: Box<dyn FnOnce(Result<(), String>) + 'static>) {
    let ks = match crate::agent::parse_key_spec(spec) {
        Ok(ks) => ks,
        Err(e) => return on_done(Err(e)),
    };
    let events = key_events(&ks).map(|e| ("Input.dispatchKeyEvent", e)).to_vec();
    dispatch_cdp_input(wv, events, on_done);
}

/// Sends input in order. The engine handles it in that order too, so only the last answer matters.
fn dispatch_cdp_input(
    wv: &ICoreWebView2,
    mut events: Vec<(&'static str, serde_json::Value)>,
    on_done: Box<dyn FnOnce(Result<(), String>) + 'static>,
) {
    let Some((last_method, last)) = events.pop() else {
        return on_done(Ok(()));
    };
    for (method, params) in events {
        crate::webview::call_cdp_method(wv, method, &params.to_string(), |_| {});
    }
    crate::webview::call_cdp_method(wv, last_method, &last.to_string(), move |r| {
        on_done(r.map(|_| ()).map_err(|_| PAGE_GONE.to_string()));
    });
}

/// Longer text is inserted at once, as if it was pasted.
const AGENT_TYPE_MAX: usize = 300;

/// What typing this text takes: a key press per character, as far as there is a key for it.
fn typing_events(text: &str) -> Vec<(&'static str, serde_json::Value)> {
    let insert = |t: &str| ("Input.insertText", serde_json::json!({ "text": t }));
    let text = text.replace("\r\n", "\n");
    if text.chars().count() > AGENT_TYPE_MAX {
        return vec![insert(&text)];
    }
    let mut events = Vec::new();
    let mut keyless = String::new();
    for ch in text.chars() {
        let Some(ks) = crate::agent::key_for_char(ch) else {
            keyless.push(ch);
            continue;
        };
        if !keyless.is_empty() {
            events.push(insert(&std::mem::take(&mut keyless)));
        }
        events.extend(key_events(&ks).map(|e| ("Input.dispatchKeyEvent", e)));
    }
    if !keyless.is_empty() {
        events.push(insert(&keyless));
    }
    events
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
fn agent_access(st: &AppState, tab_id: u64) -> [bool; 4] {
    let tab = st.tabs.iter().find(|t| t.id == tab_id);
    let is = |f: fn(&Tab) -> bool| tab.is_some_and(f);
    [st.agent_paused, is(|t| t.agent_accessible), is(|t| t.agent_view_only), is(|t| t.agent_handover.is_some())]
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
            || !matches!(st.overlay_mode, OverlayMode::Hidden | OverlayMode::TabPreview)
            || st.tabs.iter().any(|t| t.id == tab_id && t.agent_in_background);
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

/// What a function of `assets/agent.js` answered, with its refusal as an error.
fn page_answer(res: Result<serde_json::Value, String>) -> Result<serde_json::Value, String> {
    let v = res?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
        return Ok(v);
    }
    Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("The page did not answer.").to_string())
}

/// Scrolls the element into view and returns where it is and what it is called.
fn locate_agent_target<F>(wv: &ICoreWebView2, js: &str, on_done: F)
where
    F: FnOnce(Result<(AgentTarget, String), String>) + 'static,
{
    cdp_eval_json(wv, js, true, move |res| {
        on_done(page_answer(res).map(|v| {
            let num = |k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
            let target = AgentTarget {
                at: Some((num("x"), num("y"))),
                rect: Some((num("rx"), num("ry"), num("rw"), num("rh"))),
            };
            let label = v.get("label").and_then(|s| s.as_str()).unwrap_or("");
            (target, label.to_string())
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
    (action, modifiers): (String, i32),
    label: &str,
    target: AgentTarget,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    let (x, y) = target.at.unwrap_or_default();
    let is_hover = action == "hover";
    let kind = ClickKind {
        clicks: if action == "dblclick" { 2 } else { 1 },
        button: if action == "right_click" { "right" } else { "left" },
        modifiers,
    };
    if kind.button == "right" {
        crate::agent::expect_right_click(tab_id);
    }
    show_agent_visual(state_rc, wv, tab_id, pointer_verb(&action), label, target, !is_hover);
    mark_agent_input(state_rc, tab_id);
    let finish = move |r: Result<(), String>| {
        on_done(r.map(|_| serde_json::json!({ "ok": true, "action": action, "x": x, "y": y })));
    };
    if is_hover {
        let mv = serde_json::json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
        crate::webview::call_cdp_method(wv, "Input.dispatchMouseEvent", &mv, move |r| finish(r.map(|_| ())));
    } else {
        dispatch_cdp_click(wv, (x, y), kind, Box::new(finish));
    }
}

fn pointer_verb(action: &str) -> &'static str {
    match action {
        "hover" => "Hovering",
        "dblclick" => "Double-clicking",
        "right_click" => "Right-clicking",
        _ => "Clicking",
    }
}

/// Goes on after `ms`.
fn after_ms(state_rc: &Rc<RefCell<AppState>>, wv: &ICoreWebView2, ms: u64, go: impl FnOnce(&Rc<RefCell<AppState>>) + 'static) {
    let state_rc = state_rc.clone();
    cdp_eval_json(wv, &format!("new Promise(r => setTimeout(r, {ms}))"), true, move |_| go(&state_rc));
}

/// A drag that is under way.
struct AgentDrag {
    wv: ICoreWebView2,
    tab_id: u64,
    from: (f64, f64),
    to: (f64, f64),
    /// What is being dragged, if the page uses the browser's own drag and drop.
    data: Option<serde_json::Value>,
    on_done: AgentDone,
}

/// The mouse makes this many moves on its way, so that the page can follow.
const DRAG_MOVES: u32 = 12;

fn start_agent_drag(state_rc: &Rc<RefCell<AppState>>, drag: AgentDrag) {
    if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == drag.tab_id) {
        tab.agent_drag = None;
    }
    let (x, y) = drag.from;
    // Without this Windows itself would take over the drag, with the user's mouse.
    crate::webview::call_cdp_method(&drag.wv, "Input.setInterceptDrags", "{\"enabled\":true}", |_| {});
    cdp_eval_json(&drag.wv, &crate::agent::build_drop_watch_js(true), false, |_| {});
    let press = vec![
        ("Input.dispatchMouseEvent", serde_json::json!({ "type": "mouseMoved", "x": x, "y": y })),
        ("Input.dispatchMouseEvent", serde_json::json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 })),
    ];
    let (state_c, wv) = (state_rc.clone(), drag.wv.clone());
    dispatch_cdp_input(&wv, press, Box::new(move |_| move_agent_drag(&state_c, drag, 1)));
}

fn move_agent_drag(state_rc: &Rc<RefCell<AppState>>, mut drag: AgentDrag, step: u32) {
    if drag.data.is_none() {
        let mut st = state_rc.borrow_mut();
        drag.data = st.tabs.iter_mut().find(|t| t.id == drag.tab_id).and_then(|t| t.agent_drag.take());
        drop(st);
        if let Some(data) = &drag.data {
            let (x, y) = drag.from;
            let enter = serde_json::json!({ "type": "dragEnter", "x": x, "y": y, "data": data });
            crate::webview::call_cdp_method(&drag.wv, "Input.dispatchDragEvent", &enter.to_string(), |_| {});
        }
    }
    if step > DRAG_MOVES + 1 {
        return end_agent_drag(state_rc, drag);
    }
    // The last place comes twice: some pages only look at where the drag goes with the next move.
    let part = f64::from(step.min(DRAG_MOVES)) / f64::from(DRAG_MOVES);
    let x = drag.from.0 + (drag.to.0 - drag.from.0) * part;
    let y = drag.from.1 + (drag.to.1 - drag.from.1) * part;
    let event = match &drag.data {
        Some(data) => ("Input.dispatchDragEvent", serde_json::json!({ "type": "dragOver", "x": x, "y": y, "data": data })),
        None => ("Input.dispatchMouseEvent", serde_json::json!({ "type": "mouseMoved", "x": x, "y": y, "button": "left", "buttons": 1 })),
    };
    let wv = drag.wv.clone();
    let state_c = state_rc.clone();
    dispatch_cdp_input(&wv, vec![event], Box::new(move |_| {
        let wv = drag.wv.clone();
        after_ms(&state_c, &wv, 16, move |state_rc| move_agent_drag(state_rc, drag, step + 1));
    }));
}

fn end_agent_drag(state_rc: &Rc<RefCell<AppState>>, drag: AgentDrag) {
    let AgentDrag { wv, tab_id, from, to, data, on_done } = drag;
    let mut events = Vec::new();
    if let Some(data) = &data {
        events.push(("Input.dispatchDragEvent", serde_json::json!({ "type": "drop", "x": to.0, "y": to.1, "data": data })));
    }
    events.push(("Input.dispatchMouseEvent", serde_json::json!({ "type": "mouseReleased", "x": to.0, "y": to.1, "button": "left", "clickCount": 1 })));
    events.push(("Input.setInterceptDrags", serde_json::json!({ "enabled": false })));
    let own = data.is_some();
    let (state_c, wv_c) = (state_rc.clone(), wv.clone());
    let access = agent_access(&state_rc.borrow(), tab_id);
    dispatch_cdp_input(&wv, events, Box::new(move |_| {
        cdp_eval_json(&wv_c, &crate::agent::build_drop_watch_js(false), false, move |res| {
            let refused = own && res.is_ok_and(|v| v.as_bool() == Some(false));
            on_done(if agent_access(&state_c.borrow(), tab_id) != access {
                Err("Stopped by the user.".to_string())
            } else if refused {
                Err("What is at the place to drop did not take it. Nothing was dropped.".to_string())
            } else {
                Ok(serde_json::json!({ "ok": true, "action": "drag", "x": from.0, "y": from.1, "to_x": to.0, "to_y": to.1 }))
            });
        });
    }));
}

/// Gives the target of `type` or `press_key` the keyboard. Without one the keys go to what has it.
fn focus_agent_target(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    tab_id: u64,
    (verb, label): (&'static str, &str),
    (ref_id, selector): (Option<String>, Option<String>),
    typing: bool,
    go: AgentDone,
) {
    let focus_js = crate::agent::build_focus_js(ref_id.as_deref(), selector.as_deref(), typing);
    if ref_id.is_none() && selector.is_none() {
        show_agent_visual(state_rc, wv, tab_id, verb, label, AgentTarget::default(), false);
        cdp_eval_json(wv, &focus_js, false, move |res| go(page_answer(res)));
        return;
    }
    let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref(), TargetUse::Script);
    let wv_c = wv.clone();
    approach_agent_target(state_rc, wv, tab_id, verb, &js, Box::new(move |res| match res {
        Ok(()) => cdp_eval_json(&wv_c, &focus_js, false, move |res| go(page_answer(res))),
        Err(e) => go(Err(e)),
    }));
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
    let state_c = state_rc.clone();
    let wv_c = wv.clone();
    wake_hidden_tab(state_rc, &wv, tab_id, Box::new(move |res| match res {
        Ok(()) => run_awake_agent_act(&state_c, wv_c, tab_id, params, on_done),
        Err(e) => on_done(Err(e)),
    }));
}

/// The size, in CSS pixels, that the tab's page has when it is alone in the window.
fn agent_window_viewport(st: &AppState, tab_id: u64) -> (i64, i64) {
    let mut rc = RECT::default();
    let ctrl = st.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.controller.as_ref());
    if unsafe { GetClientRect(st.hwnd, &mut rc) }.is_err() || rc.right <= 0 {
        return (i64::from(crate::agent::DEFAULT_AGENT_VIEWPORT.0), i64::from(crate::agent::DEFAULT_AGENT_VIEWPORT.1));
    }
    let chrome = effective_chrome_height_dip(st) * (st.dpi.max(96) as f32 / 96.0);
    let scale = ctrl.map_or(1.0, crate::webview::page_scale).max(0.1);
    let css = |px: f64| (px / scale).round() as i64;
    (css(f64::from(rc.right)), css(f64::from(rc.bottom) - f64::from(chrome.round())))
}

fn run_awake_agent_act(
    state_rc: &Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    params: serde_json::Value,
    on_done: Box<dyn FnOnce(Result<serde_json::Value, String>) + 'static>,
) {
    if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
        tab.agent_opened.clear();
        tab.agent_opened_told.clear();
        tab.agent_input_sent = false;
    }
    let action = params
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let on_done: AgentDone = if matches!(action.as_str(), "hover" | "scroll" | "set_viewport") {
        on_done
    } else {
        let (state_c, wv_c) = (state_rc.clone(), wv.clone());
        let url = crate::webview::live_source(&wv);
        Box::new(move |res| finish_agent_input(&state_c, &wv_c, tab_id, url, res, on_done))
    };
    let ref_id = params.get("ref").and_then(|v| v.as_str()).map(str::to_string);
    let selector = params
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    match action.as_str() {
        "drag" => {
            let js = crate::agent::build_drag_points_js(&params);
            let (state_c, wv_c, js_c) = (state_rc.clone(), wv.clone(), js.clone());
            approach_agent_target(state_rc, &wv, tab_id, "Dragging", &js, Box::new(move |res| {
                if let Err(e) = res {
                    return on_done(Err(e));
                }
                let wv_d = wv_c.clone();
                cdp_eval_json(&wv_c, &js_c, true, move |res| {
                    let v = match page_answer(res) {
                        Ok(v) => v,
                        Err(e) => return on_done(Err(e)),
                    };
                    let num = |k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
                    let (from, to) = ((num("x"), num("y")), (num("tx"), num("ty")));
                    let label = v.get("label").and_then(|l| l.as_str()).unwrap_or("");
                    show_agent_visual(&state_c, &wv_d, tab_id, "Dragging", label, AgentTarget { at: Some(to), rect: None }, false);
                    mark_agent_input(&state_c, tab_id);
                    start_agent_drag(&state_c, AgentDrag { wv: wv_d, tab_id, from, to, data: None, on_done });
                });
            }));
        }
        "click" | "dblclick" | "right_click" | "hover" => {
            let modifiers = crate::agent::modifier_bits(params.get("modifiers"));
            let on_done: AgentDone = if action == "right_click" {
                cdp_eval_json(&wv, &crate::agent::build_menu_watch_js(true), false, |_| {});
                let wv_m = wv.clone();
                Box::new(move |res| {
                    let mut v = match res {
                        Ok(v) => v,
                        Err(e) => return on_done(Err(e)),
                    };
                    cdp_eval_json(&wv_m, &crate::agent::build_menu_watch_js(false), false, move |own| {
                        if own.is_ok_and(|o| o.as_bool() == Some(false)) {
                            v["note"] = "The page has no menu of its own here. The browser's menu was kept closed.".into();
                        }
                        on_done(Ok(v));
                    });
                })
            } else {
                on_done
            };
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            if let (Some(x), Some(y)) = (
                params.get("x").and_then(|v| v.as_f64()),
                params.get("y").and_then(|v| v.as_f64()),
            ) {
                let target = AgentTarget { at: Some((x, y)), rect: None };
                cdp_eval_json(&wv, &crate::agent::build_point_in_view_js(x, y), false, move |res| {
                    if let Err(e) = page_answer(res) {
                        return on_done(Err(e));
                    }
                    show_agent_visual(&state_c, &wv_c, tab_id, pointer_verb(&action), "", target, false);
                    let (state_p, wv_p) = (state_c.clone(), wv_c.clone());
                    pause_for_viewer(&state_c, &wv_c, tab_id, crate::agent::AGENT_GLIDE_MS + 40, Box::new(move |res| match res {
                        Ok(()) => run_agent_pointer(&state_p, &wv_p, tab_id, (action, modifiers), "", target, on_done),
                        Err(e) => on_done(Err(e)),
                    }));
                });
                return;
            }
            let target_use = if action == "hover" { TargetUse::Hover } else { TargetUse::Click };
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref(), target_use);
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
                        run_agent_pointer(&state_c, &wv_p, tab_id, (action, modifiers), &label, target, on_done)
                    }
                    Err(e) => on_done(Err(e)),
                });
            }));
        }
        "fill" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref(), TargetUse::Script);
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
                mark_agent_input(&state_c, tab_id);
                cdp_eval_json(&wv_c, &js, true, move |res| match page_answer(res) {
                    Ok(_) if submit => submit_agent_text(&state_c, &wv_f, tab_id, "fill", on_done),
                    Ok(v) => {
                        let mut out = serde_json::json!({ "ok": true, "action": "fill" });
                        if let Some(value) = v.get("value") {
                            out["value"] = value.clone();
                            out["note"] = "The field holds this now, not exactly the text that was given.".into();
                        }
                        on_done(Ok(out));
                    }
                    Err(e) => on_done(Err(e)),
                });
            }));
        }
        "type" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            focus_agent_target(state_rc, &wv, tab_id, ("Typing", ""), (ref_id, selector), true, Box::new(move |res| {
                let focus = match res {
                    Ok(v) => v,
                    Err(e) => return on_done(Err(e)),
                };
                mark_agent_input(&state_c, tab_id);
                let wv_s = wv_c.clone();
                dispatch_cdp_input(&wv_c, typing_events(&text), Box::new(move |r| {
                    if let Err(e) = r {
                        return on_done(Err(e));
                    }
                    if submit {
                        return submit_agent_text(&state_c, &wv_s, tab_id, "type", on_done);
                    }
                    let mut out = serde_json::json!({ "ok": true, "action": "type" });
                    if let Some(note) = focus.get("note") {
                        out["note"] = note.clone();
                    }
                    on_done(Ok(out));
                }));
            }));
        }
        "press_key" => {
            let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("Enter").to_string();
            if let Err(e) = crate::agent::parse_key_spec(&key) {
                return on_done(Err(e));
            }
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            let label = key.clone();
            focus_agent_target(state_rc, &wv, tab_id, ("Pressing", &label), (ref_id, selector), false, Box::new(move |res| {
                if let Err(e) = res {
                    return on_done(Err(e));
                }
                mark_agent_input(&state_c, tab_id);
                let spec = key.clone();
                dispatch_cdp_key(&wv_c, &spec, Box::new(move |r| {
                    on_done(r.map(|_| serde_json::json!({ "ok": true, "action": "press_key", "key": key })));
                }));
            }));
        }
        "scroll" => {
            let num = |k: &str| params.get(k).and_then(|v| v.as_f64());
            let dx = num("dx").unwrap_or(0.0);
            // Only down by default if no direction is given.
            let dy = num("dy").unwrap_or(if dx == 0.0 { 500.0 } else { 0.0 });
            let point = num("x").zip(num("y"));
            let visual = AgentTarget { at: point, rect: None };
            show_agent_visual(state_rc, &wv, tab_id, "Scrolling", "", visual, false);
            let js = crate::agent::build_scroll_js(ref_id.as_deref(), selector.as_deref(), point, (dx, dy));
            cdp_eval_json(&wv, &js, false, move |res| on_done(page_answer(res)));
        }
        "select" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let js = crate::agent::build_resolve_target_js(ref_id.as_deref(), selector.as_deref(), TargetUse::Script);
            let state_c = state_rc.clone();
            let wv_c = wv.clone();
            approach_agent_target(state_rc, &wv, tab_id, "Selecting in", &js, Box::new(move |res| {
                if let Err(e) = res {
                    on_done(Err(e));
                    return;
                }
                let build = move |pressed| crate::agent::build_select_js(ref_id.as_deref(), selector.as_deref(), &text, pressed);
                let (js, check) = (build(false), build(true));
                mark_agent_input(&state_c, tab_id);
                let wv_k = wv_c.clone();
                cdp_eval_json(&wv_c, &js, false, move |res| match page_answer(res) {
                    // The page has the option before it chosen now, so that this key gets to it.
                    Ok(v) if v["press"] == true => {
                        let wv_s = wv_k.clone();
                        dispatch_cdp_key(&wv_k, "ArrowDown", Box::new(move |res| match res {
                            Ok(()) => cdp_eval_json(&wv_s, &check, false, move |res| on_done(page_answer(res))),
                            Err(e) => on_done(Err(e)),
                        }));
                    }
                    res => on_done(res),
                });
            }));
        }
        "set_viewport" => {
            let own = agent_window_viewport(&state_rc.borrow(), tab_id);
            let size = |k: &str| params.get(k).and_then(|v| v.as_i64());
            let sized = size("width").is_some();
            let w = size("width").unwrap_or(own.0).clamp(320, 3840) as i32;
            let h = size("height").unwrap_or(own.1).clamp(240, 2160) as i32;
            let on_screen = {
                let mut st = state_rc.borrow_mut();
                if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.agent_viewport = (w, h);
                }
                is_tab_on_screen(&st, tab_id)
            };
            layout_webviews(state_rc);
            let state_c = state_rc.clone();
            // The page takes on its new size when it draws the next time.
            wake_hidden_tab(state_rc, &wv, tab_id, Box::new(move |_| {
                let mut res = {
                    let st = state_c.borrow();
                    let tab = st.tabs.iter().find(|t| t.id == tab_id);
                    tab.map(agent_page_size).unwrap_or_else(|| serde_json::json!({ "width": w, "height": h }))
                };
                if on_screen && sized && (res["width"] != w || res["height"] != h) {
                    return on_done(Err(format!(
                        "The page stays {}x{}: the user has this tab on screen, so it keeps the window's size. It gets {w}x{h} once they switch away. To test a size now, open a tab with a viewport.",
                        res["width"], res["height"]
                    )));
                }
                res["ok"] = true.into();
                on_done(Ok(res));
            }));
        }
        other => on_done(Err(format!("Unknown action '{other}'."))),
    }
}

const SITE_BLOCKED: &str = "The user keeps AI apps off this site.";
const VIEW_ONLY: &str = "The user lets AI apps only look at this tab, not use it.";

pub(super) struct AgentBatchCtx {
    state_rc: Rc<RefCell<AppState>>,
    wv: ICoreWebView2,
    tab_id: u64,
    steps: Vec<serde_json::Value>,
    return_snapshot: bool,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    results: Rc<RefCell<Vec<serde_json::Value>>>,
}

/// The results of the steps that worked, for the message about the one that did not.
fn batch_results_text(results: &[serde_json::Value]) -> String {
    if results.is_empty() {
        return String::new();
    }
    format!("\nResults of the steps before it: {}", serde_json::json!(results))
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
        if st.tabs.iter().any(|t| t.id == ctx.tab_id && t.agent_view_only) {
            return Some(VIEW_ONLY.to_string());
        }
    }
    get_agent_tab_webview(&ctx.state_rc, ctx.tab_id).err()
}

pub(super) fn run_agent_batch_step(ctx: AgentBatchCtx, idx: usize) {
    if ctx.rpc.is_answered() {
        // A dialog stopped it.
        return;
    }
    if let Some(reason) = agent_batch_stop_reason(&ctx) {
        let done = batch_results_text(&ctx.results.borrow());
        ctx.rpc.reply_err(format!("Batch stopped before step {idx}: {reason}{done}"));
        return;
    }
    if idx >= ctx.steps.len() {
        let results = ctx.results.borrow().clone();
        if ctx.return_snapshot {
            let AgentBatchCtx { state_rc, tab_id, rpc, .. } = ctx;
            let js = crate::agent::build_snapshot_js(true, "", false, 0, agent_next_ref(&state_rc, tab_id));
            cdp_eval_json(&ctx.wv, &js, false, move |res| {
                let res = get_agent_tab_webview(&state_rc, tab_id).and_then(|_| page_answer(res));
                rpc.reply_ok(match res {
                    Ok(val) => {
                        note_agent_refs(&state_rc, tab_id, &val);
                        serde_json::json!({ "results": results, "snapshot": crate::agent::format_snapshot_text(&val, 16_000) })
                    }
                    Err(e) => serde_json::json!({ "results": results, "snapshot_error": e }),
                });
            });
        } else {
            ctx.rpc.reply_ok(serde_json::json!({ "results": results }));
        }
        return;
    }

    let step = ctx.steps[idx].clone();
    let is_wait = step.get("wait_for").is_some_and(|v| !v.is_null())
        || step.get("action").and_then(|v| v.as_str()) == Some("wait_for");
    let state_rc = ctx.state_rc.clone();
    let wv = ctx.wv.clone();
    let tab_id = ctx.tab_id;

    let cb: AgentDone = Box::new(move |res| match res {
        Ok(val) => {
            ctx.results.borrow_mut().push(val);
            run_agent_batch_step(ctx, idx + 1);
        }
        Err(err) => {
            let done = batch_results_text(&ctx.results.borrow());
            ctx.rpc.reply_err(format!("Batch step {idx} failed: {err}{done}"));
        }
    });

    if is_wait {
        let args = step.get("wait_for").filter(|v| v.is_object()).unwrap_or(&step);
        start_agent_wait(&state_rc, tab_id, args, cb);
    } else {
        run_agent_act(&state_rc, wv, tab_id, step, cb);
    }
}

/// Takes the picture. `whole_frames` also draws frames from other sites that are out of view, which
/// the engine otherwise leaves blank: the page is as tall as its content for a moment.
/// `part` is the part of the page to take, if not all of it.
fn capture_agent_page<F>(
    wv: &ICoreWebView2,
    quality: u64,
    (full_page, whole_frames): (bool, bool),
    part: Option<serde_json::Value>,
    on_done: F,
) where
    F: FnOnce(Result<serde_json::Value, String>) + 'static,
{
    let shoot = move |wv: &ICoreWebView2, done: Box<dyn FnOnce(Result<serde_json::Value, String>)>| {
        let mut params = serde_json::json!({ "format": "jpeg", "quality": quality, "captureBeyondViewport": full_page });
        if let Some(part) = part {
            params["clip"] = part;
        }
        crate::webview::call_cdp_method(wv, "Page.captureScreenshot", &params.to_string(), move |res| {
            done(res.map(|v| v.get("data").cloned().unwrap_or_default()));
        });
    };
    if !whole_frames {
        shoot(wv, Box::new(on_done));
        return;
    }
    let wv_c = wv.clone();
    cdp_eval_json(wv, &crate::agent::build_tall_page_js(), false, move |res| {
        let wv = wv_c;
        let num = |v: &serde_json::Value, k: &str| v.get(k).and_then(|n| n.as_f64()).unwrap_or(0.0);
        let Some(size) = res.ok().filter(|v| num(v, "h") > 0.0) else {
            shoot(&wv, Box::new(on_done));
            return;
        };
        let metrics = serde_json::json!({
            "width": num(&size, "w") as i64,
            "height": num(&size, "h") as i64,
            "deviceScaleFactor": 0,
            "mobile": false,
        });
        let back = format!("scrollTo({{ left: {}, top: {}, behavior: 'instant' }})", num(&size, "x"), num(&size, "y"));
        crate::webview::call_cdp_method(&wv, "Emulation.setDeviceMetricsOverride", &metrics.to_string(), |_| {});
        let drawn = "new Promise(r => { const go = () => setTimeout(r, 120); requestAnimationFrame(() => requestAnimationFrame(go)); setTimeout(r, 600); })";
        let wv_s = wv.clone();
        cdp_eval_json(&wv, drawn, true, move |_| {
            let wv_b = wv_s.clone();
            shoot(&wv_s, Box::new(move |res| {
                crate::webview::call_cdp_method(&wv_b, "Emulation.clearDeviceMetricsOverride", "{}", |_| {});
                cdp_eval_json(&wv_b, &back, false, |_| {});
                on_done(res);
            }));
        });
    });
}

/// Deletes a workspace that an agent made, with the agent's tabs in it. Returns its name.
fn delete_agent_workspace(state_rc: &Rc<RefCell<AppState>>, spec: &str) -> Result<String, String> {
    let (id, name, tabs, other) = {
        let mut st = state_rc.borrow_mut();
        st.workspaces = st.storage.list_workspaces();
        let (id, name) = resolve_agent_workspace(&mut st, Some(spec), false)
            .map_err(|_| format!("Workspace '{spec}' not found."))?;
        if !st.agent_workspaces.contains(&id) {
            return Err(format!("Workspace '{name}' was not made by an AI app since Edgey started, so only the user can delete it."));
        }
        let windows = all_window_states();
        let others_use_it = windows.iter().filter(|w| !Rc::ptr_eq(w, state_rc)).any(|w| {
            w.try_borrow().is_ok_and(|s| s.active_workspace_id == id || s.tabs.iter().any(|t| t.workspace_id == id))
        });
        let has_user_tabs = st
            .tabs
            .iter()
            .any(|t| t.workspace_id == id && !t.agent_owned && t.url != NEWTAB_URL);
        if others_use_it || has_user_tabs {
            return Err(format!("Workspace '{name}' holds tabs of the user, so only they can delete it."));
        }
        let Some(other) = st.workspaces.iter().find(|w| w.id != id).map(|w| w.id) else {
            return Err("The last workspace can't be deleted.".to_string());
        };
        let tabs: Vec<u64> = st.tabs.iter().filter(|t| t.workspace_id == id).map(|t| t.id).collect();
        (id, name, tabs, (st.active_workspace_id == id).then_some(other))
    };
    if let Some(other) = other {
        switch_to_workspace(state_rc, other);
    }
    for tab in tabs {
        handle_event(state_rc, AppEvent::CloseTab(Some(tab)));
    }
    {
        let mut st = state_rc.borrow_mut();
        st.storage.delete_workspace(id);
        st.workspaces.retain(|w| w.id != id);
        st.agent_workspaces.remove(&id);
    }
    push_chrome_state(state_rc);
    broadcast_settings_state(state_rc);
    save_session_now(state_rc);
    Ok(name)
}

/// Shows that the tab goes elsewhere, and has the call answered once it is there.
fn begin_agent_navigation(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    rpc: &std::sync::Arc<crate::agent::AgentRpcRequest>,
    tab_id: u64,
    url: &str,
    (wait, history, timeout_ms): (bool, bool, u64),
) {
    follow_agent_tab(state_rc, tab_id, None);
    set_agent_status(state_rc, format!("Navigating {}", extract_host(url)));
    show_agent_visual(state_rc, wv, tab_id, "Navigating…", &extract_host(url), AgentTarget::default(), false);
    let replaced: Vec<PendingAgentNavWait> = {
        let mut st = state_rc.borrow_mut();
        let (old, mut keep): (Vec<_>, Vec<_>) = st.pending_agent_nav_waits.drain(..).partition(|w| w.tab_id == tab_id);
        if wait {
            keep.push(PendingAgentNavWait {
                tab_id,
                rpc: rpc.clone(),
                deadline: Instant::now() + std::time::Duration::from_millis(timeout_ms),
                url: url.to_string(),
                nav_id: None,
                history,
                since: Instant::now(),
            });
        }
        st.pending_agent_nav_waits = keep;
        old
    };
    for w in replaced {
        w.rpc.reply_err(format!("Another navigate call sent tab {tab_id} elsewhere before {} loaded.", w.url));
    }
}

struct AgentHistoryNav {
    tab_id: u64,
    back: bool,
    wait: bool,
    timeout_ms: u64,
}

fn navigate_agent_history(
    state_rc: &Rc<RefCell<AppState>>,
    wv: &ICoreWebView2,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    nav: AgentHistoryNav,
) {
    let (state_c, wv_c) = (state_rc.clone(), wv.clone());
    crate::webview::call_cdp_method(wv, "Page.getNavigationHistory", "{}", move |res| {
        let history = res.unwrap_or_default();
        let at = history.get("currentIndex").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
        let to = if nav.back { at.checked_sub(1) } else { Some(at + 1) };
        let entry = to.and_then(|i| history.get("entries")?.get(i));
        let url = entry.and_then(|e| e.get("url")?.as_str()).unwrap_or("").to_string();
        let which = if nav.back { "earlier" } else { "later" };
        if url.is_empty() || url.starts_with("edgey:") || url.starts_with("data:") {
            return rpc.reply_err(format!("Tab {} has no {which} page.", nav.tab_id));
        }
        if crate::agent::is_site_blocked(&url, &state_c.borrow().config.agent_blocked_sites) {
            return rpc.reply_err(SITE_BLOCKED);
        }
        begin_agent_navigation(&state_c, &wv_c, &rpc, nav.tab_id, &url, (nav.wait, true, nav.timeout_ms));
        let id = serde_json::json!({ "entryId": entry.map(|e| e["id"].clone()) }).to_string();
        crate::webview::call_cdp_method(&wv_c, "Page.navigateToHistoryEntry", &id, |_| {});
        if !nav.wait {
            rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": nav.tab_id, "url": url }));
        }
    });
}

/// Hands a tab to the user, or goes on waiting for their answer.
fn request_user(
    state_rc: &Rc<RefCell<AppState>>,
    rpc: std::sync::Arc<crate::agent::AgentRpcRequest>,
    params: &serde_json::Value,
) {
    let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let text = params.get("message").and_then(|v| v.as_str()).unwrap_or("");
    let message: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect();
    let wait_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(45_000).clamp(1_000, 50_000);
    if let Err(e) = agent_tab_webview(state_rc, tab_id) {
        rpc.reply_err(e);
        return;
    }
    let (answer, waiting) = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else { return };
        // The user may have answered while no call was waiting.
        let answer = tab.agent_user_answer.take().filter(|(m, _)| message.is_empty() || *m == message);
        (answer.map(|(_, status)| status), tab.agent_handover.is_some())
    };
    if let Some(status) = answer {
        rpc.reply_ok(user_answer(state_rc, tab_id, status));
        return;
    }
    if message.is_empty() && !waiting {
        rpc.reply_err("request_user needs a message: what should the user do?");
        return;
    }
    if !waiting {
        release_agent_tab(state_rc, tab_id);
    }
    let (busy, hwnd) = {
        let mut st = state_rc.borrow_mut();
        if !message.is_empty() {
            let app = crate::ai_apps::name_of(rpc.req.client.as_deref());
            if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.agent_handover = Some(AgentHandover { app, message });
            }
        }
        st.agent_user_calls.push(AgentUserCall {
            tab_id,
            rpc,
            deadline: Instant::now() + std::time::Duration::from_millis(wait_ms),
        });
        (st.browser_fullscreen || st.html_fullscreen_tab_id == Some(st.active_tab_id), st.hwnd)
    };
    if !waiting {
        // Someone who watches a film gets the taskbar button and the toolbar mark, not the tab.
        if !busy {
            follow_agent_tab(state_rc, tab_id, Some(true));
        }
        crate::window::flash_until_seen(hwnd);
    }
    layout_webviews(state_rc);
    push_chrome_state(state_rc);
}

/// The tab is no longer for AI apps, and what was set for them there is gone too.
pub(super) fn stop_sharing(tab: &mut Tab) {
    tab.agent_accessible = false;
    tab.agent_view_only = false;
    tab.agent_handover = None;
    tab.agent_user_answer = None;
}

fn user_answer(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, status: &str) -> serde_json::Value {
    let mut info = agent_tab_info(&state_rc.borrow(), tab_id).unwrap_or_default();
    info["status"] = status.into();
    info
}

/// The user is done with the tab, or does not want to do what was asked.
pub(super) fn end_agent_handover(state_rc: &Rc<RefCell<AppState>>, tab_id: u64, status: &'static str) {
    let calls = {
        let mut st = state_rc.borrow_mut();
        let Some(tab) = st.tabs.iter_mut().find(|t| t.id == tab_id) else { return };
        let Some(handover) = tab.agent_handover.take() else { return };
        tab.agent_inflight_requests.clear();
        tab.agent_user_answer = Some((handover.message, status));
        // The agent goes on in the tab that the user looks at.
        if st.active_tab_id == tab_id {
            st.agent_last_tab = Some((tab_id, Instant::now()));
        }
        let (calls, keep): (Vec<_>, Vec<_>) = st.agent_user_calls.drain(..).partition(|c| c.tab_id == tab_id);
        st.agent_user_calls = keep;
        calls
    };
    layout_webviews(state_rc);
    push_chrome_state(state_rc);
    let waited = calls.iter().any(|c| !c.rpc.is_answered());
    for c in &calls {
        c.rpc.reply_ok(user_answer(state_rc, tab_id, status));
    }
    if waited {
        if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.agent_user_answer = None;
        }
    }
}

/// Ends the calls that waited long enough, and those whose tab is gone or no longer shared.
fn tick_agent_user_calls(state_rc: &Rc<RefCell<AppState>>) {
    let over: Vec<_> = {
        let mut st = state_rc.borrow_mut();
        let calls = std::mem::take(&mut st.agent_user_calls);
        let (keep, over): (Vec<_>, Vec<_>) = calls.into_iter().partition(|c| {
            Instant::now() < c.deadline && st.tabs.iter().any(|t| t.id == c.tab_id && t.agent_handover.is_some())
        });
        st.agent_user_calls = keep;
        over.into_iter()
            .map(|c| (st.tabs.iter().any(|t| t.id == c.tab_id && t.agent_handover.is_some()), c))
            .collect()
    };
    for (still, c) in over {
        if still {
            c.rpc.reply_ok(serde_json::json!({
                "tab_id": c.tab_id,
                "status": "waiting",
                "note": "The user has not answered yet. Call request_user again without a message to keep waiting.",
            }));
        } else {
            c.rpc.reply_err(format!("The user closed tab {} or stopped sharing it.", c.tab_id));
        }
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

    if let Err(e) = crate::agent::check_arguments(&method, &params) {
        rpc.reply_err(e);
        return;
    }

    let is_mutating = matches!(
        method.as_str(),
        "create_workspace" | "delete_workspace" | "open_tab" | "activate_tab" | "close_tab" | "move_tab" | "navigate"
            | "act" | "handle_dialog" | "batch" | "eval_js"
    );
    if read_only && is_mutating {
        rpc.reply_err(format!("Tool '{method}' is blocked because AI Agent mode is set to Read-Only."));
        return;
    }

    let results = Rc::new(RefCell::new(Vec::new()));
    if let Some(id) = params.get("tab_id").and_then(|v| v.as_u64()) {
        let refusal = {
            let st = state_rc.borrow();
            let tab = st.tabs.iter().find(|t| t.id == id && t.agent_accessible);
            tab.and_then(|t| {
                if is_mutating && t.agent_view_only {
                    return Some(VIEW_ONLY.to_string());
                }
                let leaves = matches!(method.as_str(), "navigate" | "close_tab" | "move_tab" | "activate_tab");
                let open = match t.agent_handover {
                    Some(_) => method == "request_user",
                    None => leaves,
                };
                agent_tab_closed_off(&st, t).filter(|_| !open && method != "list_downloads")
            })
        };
        if let Some(reason) = refusal {
            rpc.reply_err(reason);
            return;
        }
        let in_page = matches!(
            method.as_str(),
            "act" | "batch" | "eval_js" | "wait_for" | "find" | "snapshot" | "extract_markdown" | "screenshot"
        );
        let wants_dialog = method == "wait_for" && agent_conditions(&params).0.contains(&AgentCondition::Dialog);
        let mut st = state_rc.borrow_mut();
        let mut dialog = None;
        if let Some(tab) = st.tabs.iter_mut().find(|t| t.id == id && t.agent_accessible) {
            // A background tab the agent is working in is not idle.
            mark_tab_used(tab);
            if matches!(method.as_str(), "act" | "batch" | "eval_js") {
                tab.agent_acted_at = Some(Instant::now());
            }
            dialog = tab.agent_dialog.clone().filter(|_| in_page && !wants_dialog);
        }
        st.agent_open_calls.retain(|c| !c.rpc.is_answered());
        if in_page || method == "navigate" {
            st.agent_open_calls.push(AgentOpenCall { tab_id: id, rpc: rpc.clone(), results: results.clone() });
        }
        drop(st);
        if let Some(dialog) = dialog {
            rpc.reply_err(dialog.describe(id));
            return;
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
            let isolated = params.get("isolated").and_then(|v| v.as_bool());
            let (id, created, is_isolated) = {
                let mut st = state_rc.borrow_mut();
                st.workspaces = st.storage.list_workspaces();
                if let Some(existing) = st
                    .workspaces
                    .iter()
                    .find(|w| w.name.eq_ignore_ascii_case(&name))
                {
                    (existing.id, false, existing.isolated)
                } else {
                    let ws = st.storage.create_workspace(&name);
                    if isolated == Some(true) {
                        st.storage.set_workspace_isolated(ws.id, true);
                    }
                    st.workspaces = st.storage.list_workspaces();
                    st.agent_workspaces.insert(ws.id);
                    (ws.id, true, isolated == Some(true))
                }
            };
            if isolated.is_some_and(|want| want != is_isolated) {
                let is = if is_isolated { "has" } else { "does not have" };
                rpc.reply_err(format!("Workspace '{name}' already exists and {is} its own logins. Use another name."));
                return;
            }
            push_chrome_state(state_rc);
            broadcast_settings_state(state_rc);
            rpc.reply_ok(serde_json::json!({ "id": id, "name": name, "created": created, "isolated": is_isolated }));
        }
        "delete_workspace" => {
            let spec = params.get("workspace").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if spec.is_empty() {
                rpc.reply_err("Missing workspace.");
                return;
            }
            match delete_agent_workspace(state_rc, &spec) {
                Ok(name) => rpc.reply_ok(serde_json::json!({ "ok": true, "deleted": name })),
                Err(e) => rpc.reply_err(e),
            }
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
                    .filter_map(|t| {
                        let mut info = agent_tab_info(&st, t.id)?;
                        info["loading"] = t.is_loading.into();
                        info["owned"] = t.agent_owned.into();
                        if let Some(dialog) = t.agent_dialog.as_ref().filter(|_| agent_tab_closed_off(&st, t).is_none()) {
                            info["dialog"] = dialog.json();
                        }
                        Some(info)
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
            if crate::agent::is_site_blocked(&url, &state_rc.borrow().config.agent_blocked_sites) {
                rpc.reply_err(SITE_BLOCKED);
                return;
            }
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
                tab.agent_in_background = show == Some(false);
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
        "activate_tab" => {
            let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
            if let Err(e) = agent_tab_webview(state_rc, tab_id) {
                rpc.reply_err(e);
                return;
            }
            if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.agent_in_background = false;
            }
            follow_agent_tab(state_rc, tab_id, Some(true));
            rpc.reply_ok(agent_tab_info(&state_rc.borrow(), tab_id).unwrap_or_default());
        }
        "request_user" => request_user(state_rc, rpc, &params),
        "list_downloads" => {
            let tab_id = params.get("tab_id").and_then(|v| v.as_u64());
            let st = state_rc.borrow();
            let list: Vec<_> = st
                .downloads
                .iter()
                .filter(|d| d.agent_tab.is_some_and(|(tab, opener)| tab_id.is_none_or(|id| id == tab || Some(id) == opener)))
                .map(agent_download_info)
                .collect();
            rpc.reply_ok(serde_json::json!({ "downloads": list }));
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
                    let was_loaded = agent_tab_webview(state_rc, tab_id).is_ok();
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
            let (wv, current, _) = match agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let wait_until = params.get("wait_until").and_then(|v| v.as_str()).unwrap_or("load");
            let timeout_ms = params.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(20_000).clamp(500, 45_000);
            if let Some(action) = params.get("action").and_then(|v| v.as_str()).filter(|a| !a.is_empty()) {
                let skip_cache = params.get("skip_cache").and_then(|v| v.as_bool()).unwrap_or(false);
                let nav = AgentHistoryNav { tab_id, back: action == "back", wait: wait_until == "load", timeout_ms };
                if action == "reload" {
                    let url = crate::webview::live_source(&wv);
                    begin_agent_navigation(state_rc, &wv, &rpc, tab_id, &url, (nav.wait, false, timeout_ms));
                    let options = serde_json::json!({ "ignoreCache": skip_cache }).to_string();
                    crate::webview::call_cdp_method(&wv, "Page.reload", &options, |_| {});
                    if !nav.wait {
                        rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "url": url }));
                    }
                } else {
                    navigate_agent_history(state_rc, &wv, rpc, nav);
                }
                return;
            }
            let raw_url = params.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let url = match crate::agent::validate_agent_url(raw_url, allow_file_urls) {
                Ok(u) => u,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            if crate::agent::is_site_blocked(&url, &state_rc.borrow().config.agent_blocked_sites) {
                rpc.reply_err(SITE_BLOCKED);
                return;
            }
            let within_page = is_jump_within_page(&current, &url);
            let wait = wait_until == "load" && !within_page;
            begin_agent_navigation(state_rc, &wv, &rpc, tab_id, &url, (wait, false, timeout_ms));
            if !crate::webview::navigate_tab(&wv, &url) {
                recover_single_tab(state_rc, tab_id, "agent navigate hit dead WebView2", false);
                rpc.reply_err("WebView2 instance died; recovering tab. Please retry.");
                return;
            }
            if wait_until != "load" {
                rpc.reply_ok(serde_json::json!({ "ok": true, "tab_id": tab_id, "url": url }));
            } else if within_page {
                // Nothing loads, so nothing reports that it has.
                let state_c = state_rc.clone();
                cdp_eval_json(&wv, "new Promise(r => setTimeout(r, 50))", true, move |_| {
                    let mut info = agent_tab_info(&state_c.borrow(), tab_id).unwrap_or_default();
                    info["url"] = url.into();
                    rpc.reply_ok(info);
                });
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
            show_agent_visual(state_rc, &wv, tab_id, "Waiting…", "", AgentTarget::default(), false);
            start_agent_wait(state_rc, tab_id, &params, Box::new(move |res| match res {
                Ok(v) => rpc.reply_ok(v),
                Err(e) => rpc.reply_err(e),
            }));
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
            let within = params.get("within").and_then(|v| v.as_str()).unwrap_or("");
            let on_screen = params.get("on_screen").and_then(|v| v.as_bool()).unwrap_or(false);
            let start = params.get("start").and_then(|v| v.as_u64()).unwrap_or(0);
            let base = agent_next_ref(state_rc, tab_id);
            let js = crate::agent::build_snapshot_js(interactive_only, within, on_screen, start, base);
            let state_c = state_rc.clone();
            cdp_eval_json(&wv, &js, false, move |res| {
                let res = page_answer(res).map(|val| {
                    note_agent_refs(&state_c, tab_id, &val);
                    serde_json::Value::String(crate::agent::format_snapshot_text(&val, max_chars))
                });
                answer_from_page(&state_c, &rpc, tab_id, res);
            });
        }
        "find" => {
            let tab_id = params.get("tab_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let (wv, url, _) = match get_agent_tab_webview(state_rc, tab_id) {
                Ok(t) => t,
                Err(e) => {
                    rpc.reply_err(e);
                    return;
                }
            };
            let text = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("");
            let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(10).clamp(1, 100);
            set_agent_status(state_rc, format!("Searching {}", extract_host(&url)));
            show_agent_visual(state_rc, &wv, tab_id, "Looking for", text(if text("text").is_empty() { "role" } else { "text" }), AgentTarget::default(), false);
            let js = crate::agent::build_find_js(text("text"), text("role"), text("within"), limit, agent_next_ref(state_rc, tab_id));
            let state_c = state_rc.clone();
            cdp_eval_json(&wv, &js, false, move |res| {
                let res = page_answer(res).map(|val| {
                    note_agent_refs(&state_c, tab_id, &val);
                    serde_json::Value::String(crate::agent::format_find_text(&val))
                });
                answer_from_page(&state_c, &rpc, tab_id, res);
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
            let state_c = state_rc.clone();
            cdp_eval_json(&wv, &js, false, move |res| answer_from_page(&state_c, &rpc, tab_id, res));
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

            let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let region = params.get("region").cloned().unwrap_or_default();
            let scale = params.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0).clamp(0.1, 1.0);
            let state_c = state_rc.clone();
            let emulated = state_rc.borrow().tabs.iter().any(|t| t.id == tab_id && t.dev_state.is_active());
            let wv_c = wv.clone();
            wake_hidden_tab(state_rc, &wv, tab_id, Box::new(move |res| {
                if let Err(e) = res {
                    rpc.reply_err(e);
                    return;
                }
                let wv = wv_c;
                set_agent_visual_visible(&wv, false);
                let wv_cap = wv.clone();
                let capture = move || {
                    let wv_after = wv_cap.clone();
                    let finish = move |res: Result<(serde_json::Value, serde_json::Value), String>| {
                        if annotate {
                            cdp_eval_json(&wv_after, &crate::agent::build_annotate_refs_js(false), false, |_| {});
                        }
                        set_agent_visual_visible(&wv_after, true);
                        let res = res.map(|(data, view)| {
                            let mut out = serde_json::json!({ "__image_base64": data, "url": url, "title": title });
                            // So that a point in the picture can be turned into x and y for act.
                            out[if full_page { "page" } else { "shows" }] = view;
                            if annotate {
                                out["annotated"] = true.into();
                            }
                            out
                        });
                        answer_from_page(&state_c, &rpc, tab_id, res);
                    };
                    let js = crate::agent::build_picture_area_js(&target, &region, full_page);
                    let wv_shot = wv_cap.clone();
                    cdp_eval_json(&wv_cap, &js, false, move |res| {
                        let area = match page_answer(res) {
                            Ok(a) => a,
                            Err(e) => return finish(Err(e)),
                        };
                        let whole = target.is_empty() && region.is_null() && scale >= 1.0;
                        let part = (!whole).then(|| serde_json::json!({
                            "x": area["x"], "y": area["y"], "width": area["width"], "height": area["height"], "scale": scale,
                        }));
                        let beyond = full_page || (part.is_some() && area["beyond"] == true);
                        let view = area["view"].clone();
                        capture_agent_page(&wv_shot, quality, (beyond, full_page && !emulated), part, move |res| {
                            finish(res.map(|data| (data, view)));
                        });
                    });
                };
                if annotate {
                    cdp_eval_json(&wv, &crate::agent::build_annotate_refs_js(true), false, move |_| capture());
                } else {
                    capture();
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
                    results,
                },
                0,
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
            if let Some(tab) = state_rc.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
                tab.agent_opened.clear();
                tab.agent_opened_told.clear();
            }
            let (state_c, wv_c) = (state_rc.clone(), wv.clone());
            let url = crate::webview::live_source(&wv);
            eval_agent_js(&wv, expr.to_string(), false, Box::new(move |res| {
                let res = res.map(|v| serde_json::json!({ "result": v }));
                let state_a = state_c.clone();
                finish_agent_input(&state_c, &wv_c, tab_id, url, res, Box::new(move |res| {
                    answer_from_page(&state_a, &rpc, tab_id, res);
                }));
            }));
        }
        "handle_dialog" => {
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
            let Some(dialog) = agent_dialog(state_rc, tab_id) else {
                rpc.reply_err(format!("Tab {tab_id} shows no dialog."));
                return;
            };
            let accept = params.get("accept").and_then(|v| v.as_bool()).unwrap_or(true);
            let mut answer = serde_json::json!({ "accept": accept });
            if dialog.kind == "prompt" {
                answer["promptText"] = params
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&dialog.default_text)
                    .into();
            }
            let state_c = state_rc.clone();
            crate::webview::call_cdp_method(&wv, "Page.handleJavaScriptDialog", &answer.to_string(), move |res| {
                if let Some(tab) = state_c.borrow_mut().tabs.iter_mut().find(|t| t.id == tab_id) {
                    tab.agent_dialog = None;
                }
                match res {
                    Ok(_) => rpc.reply_ok(serde_json::json!({
                        "ok": true, "type": dialog.kind, "message": dialog.message, "accepted": accept,
                    })),
                    Err(_) => rpc.reply_err("The dialog was already closed."),
                }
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
                let blocked_sites = st.config.agent_blocked_sites.clone();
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
                    .filter(|l| !crate::agent::is_site_blocked(&l.page, &blocked_sites))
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
                let blocked_sites = st.config.agent_blocked_sites.clone();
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
                    .filter(|r| !crate::agent::is_site_blocked(&r.page, &blocked_sites))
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
    fn finds_the_navigation_it_asked_for() {
        assert!(same_address("https://example.com", "https://example.com/"));
        assert!(same_address("http://example.com/a?utm_source=x", "https://example.com/a"), "HTTPS and tracking");
        assert!(!same_address("https://example.com/", "https://example.com/second"));
        assert!(!same_address("https://example.com/", "https://example.org/"));
        assert!(is_jump_within_page("https://example.com/a", "https://example.com/a#part"));
        assert!(!is_jump_within_page("https://example.com/a#part", "https://example.com/a"), "loads again");
        assert!(!is_jump_within_page("https://example.com/b", "https://example.com/a#part"));
    }

    #[test]
    fn types_with_keys_where_there_are_any() {
        let ev = typing_events("Aé\n");
        let kinds: Vec<_> = ev.iter().map(|(m, p)| (*m, p["key"].as_str().unwrap_or("").to_string())).collect();
        let key = |k: &str| ("Input.dispatchKeyEvent", k.to_string());
        assert_eq!(kinds, [key("A"), key("A"), ("Input.insertText", String::new()), key("Enter"), key("Enter")]);
        assert_eq!(typing_events(&"a".repeat(301)).len(), 1);
    }

    #[test]
    fn logged_objects_show_their_contents() {
        let arg = serde_json::json!({ "type": "object", "description": "Object", "preview": { "properties": [
            { "name": "a", "type": "number", "value": "1" }, { "name": "b", "type": "object", "value": "Array(2)" } ] } });
        assert_eq!(console_arg_text(&arg), "{a: 1, b: Array(2)}");
        assert_eq!(console_arg_text(&serde_json::json!({ "type": "string", "value": "x" })), "x");
        assert_eq!(console_arg_text(&serde_json::json!({ "type": "undefined" })), "undefined");
    }

    #[test]
    fn shows_the_agent_tab_only_to_someone_watching() {
        let secs = std::time::Duration::from_secs;
        assert!(should_show_agent_tab(None, 1), "the agent starts");
        assert!(should_show_agent_tab(Some((1, secs(2))), 1), "the user watches its last tab");
        assert!(!should_show_agent_tab(Some((2, secs(2))), 1), "the user went elsewhere");
        assert!(should_show_agent_tab(Some((2, secs(301))), 1), "it starts again");
    }
}
