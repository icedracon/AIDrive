// The live side of roles.rs: asks the local API every ten seconds for the
// role requests waiting in the spaces this computer's owner owns, shows a
// Windows notification for each new one, keeps the tray's "N requests
// waiting" line and tooltip count, and runs the confirm window
// (splash/role.html). Decisions go to the API with the owner device token,
// the same one the dashboard sign-in uses; no assistant key decides here.
use crate::{
    brand, desktop, probe,
    roles::{self, Action, Request},
    signin,
    stack::Paths,
    supervisor, win,
};
use std::{collections::HashMap, path::PathBuf, thread, time::Duration};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{
        ToastActivatedEventArgs, ToastDismissedEventArgs, ToastNotification,
        ToastNotificationManager,
    },
    core::{HSTRING, IInspectable, Interface},
};

pub const LABEL: &str = "role";

// What happened to each notification, for "the click did nothing" reports:
// ids, buttons and outcomes only, never tokens.
pub(crate) fn log(app: &AppHandle, line: &str) {
    use std::io::Write;
    let logs = desktop(app).paths().logs();
    let _ = std::fs::create_dir_all(&logs);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("roles.log"))
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
}
const POLL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct State {
    pending: Vec<Request>,
    // Kept alive so a click on a toast still reaches this app.
    toasts: HashMap<String, ToastNotification>,
    token: Option<String>,
}

pub struct Notifier {
    aumid: String,
    icon: Option<String>,
}

impl Notifier {
    pub fn aumid(&self) -> &str {
        &self.aumid
    }

    pub fn icon(&self) -> Option<&str> {
        self.icon.as_deref()
    }
}

// Windows names a notification's sender by its AppUserModelID. The
// installer's Start-menu shortcut carries the app identifier as that ID; the
// per-user registration here gives the same ID the app's name and icon when
// no shortcut exists (a portable copy, a development build).
pub fn notifier(identifier: &str, paths: &Paths, icon: &[u8]) -> Notifier {
    let file = paths.data.join("notification-icon.png");
    let icon = std::fs::write(&file, icon).ok().map(|()| file);
    let key = format!(r"Software\Classes\AppUserModelId\{identifier}");
    let _ = win::set_user_value(&key, "DisplayName", brand::name());
    if let Some(file) = &icon {
        let _ = win::set_user_value(&key, "IconUri", &file.display().to_string());
    }
    Notifier {
        aumid: identifier.to_owned(),
        icon: icon.map(|p: PathBuf| p.display().to_string()),
    }
}

pub fn watch(app: AppHandle) {
    thread::spawn(move || {
        loop {
            thread::sleep(POLL);
            let desktop = desktop(&app);
            if !supervisor::all_healthy(&desktop.supervisor().statuses()) {
                continue;
            }
            if let Some(list) = fetch(&app) {
                sync(&app, list);
            }
        }
    });
}

fn token(app: &AppHandle, fresh: bool) -> Option<String> {
    let desktop = desktop(app);
    let mut state = desktop.roles.lock().unwrap();
    if !fresh && let Some(t) = &state.token {
        return Some(t.clone());
    }
    let t = signin::device_token(&desktop.paths(), desktop.config().api_port, fresh).ok()?;
    state.token = Some(t.clone());
    Some(t)
}

// A device token the API no longer knows (a new database) is replaced once.
pub(crate) fn call(
    app: &AppHandle,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Option<(u16, String)> {
    let port = desktop(app).config().api_port;
    for fresh in [false, true] {
        let auth = format!("Bearer {}", token(app, fresh)?);
        match probe::http(
            port,
            method,
            path,
            &[("authorization", auth.as_str())],
            body,
        ) {
            Some((401, _)) if !fresh => continue,
            other => return other,
        }
    }
    None
}

fn fetch(app: &AppHandle) -> Option<Vec<Request>> {
    #[derive(serde::Deserialize)]
    struct List {
        requests: Vec<Request>,
    }
    match call(app, "GET", "/agent/local/role-requests", None)? {
        (200, body) => serde_json::from_str::<List>(&body).ok().map(|l| l.requests),
        _ => None,
    }
}

fn sync(app: &AppHandle, list: Vec<Request>) {
    let desktop = desktop(app);
    let mut state = desktop.roles.lock().unwrap();
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
        desktop.notifier.aumid.as_str(),
    ));
    state.toasts.retain(|id, toast| {
        let keep = list.iter().any(|r| &r.id == id);
        if !keep && let Ok(n) = &notifier {
            let _ = n.Hide(&*toast);
        }
        keep
    });
    for request in &list {
        if state.toasts.contains_key(&request.id) {
            continue;
        }
        match show(app, &desktop.notifier, request) {
            Ok(toast) => {
                log(app, &format!("shown {} {}", request.role, request.id));
                state.toasts.insert(request.id.clone(), toast);
            }
            Err(e) => log(app, &format!("show failed {}: {e}", request.id)),
        }
    }
    let count = list.len();
    state.pending = list;
    drop(state);
    crate::set_waiting(app, count);
}

fn show(
    app: &AppHandle,
    notifier: &Notifier,
    request: &Request,
) -> windows::core::Result<ToastNotification> {
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(roles::toast_xml(
        request,
        notifier.icon.as_deref(),
    )))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    toast.SetTag(&HSTRING::from(request.id.as_str()))?;
    let handle = app.clone();
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, args| {
            let arguments = args
                .ok()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>())
                .and_then(|a| a.Arguments())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let app = handle.clone();
            // Off the notification thread: decisions are network calls.
            thread::spawn(move || {
                log(&app, &format!("activated {arguments}"));
                on_toast(&app, &arguments)
            });
            Ok(())
        },
    ))?;
    let handle = app.clone();
    let id = request.id.clone();
    toast.Dismissed(&TypedEventHandler::<
        ToastNotification,
        ToastDismissedEventArgs,
    >::new(move |_, args| {
        let reason = args
            .ok()
            .and_then(|a| a.Reason())
            .map(|r| r.0)
            .unwrap_or(-1);
        // 0 the owner closed it, 1 hidden by the app, 2 timed out.
        log(&handle, &format!("dismissed {id} reason={reason}"));
        Ok(())
    }))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(notifier.aumid.as_str()))?
        .Show(&toast)?;
    Ok(toast)
}

// A notification without buttons, for what a toast click could not do.
pub(crate) fn notice(app: &AppHandle, text: &str) {
    let desktop = desktop(app);
    let xml = format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text></binding></visual></toast>"#,
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    );
    let shown = (|| -> windows::core::Result<()> {
        let doc = XmlDocument::new()?;
        doc.LoadXml(&HSTRING::from(xml))?;
        let toast = ToastNotification::CreateToastNotification(&doc)?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
            desktop.notifier.aumid.as_str(),
        ))?
        .Show(&toast)
    })();
    if let Err(e) = shown {
        eprintln!("warning: notice failed: {e}");
    }
}

fn find(app: &AppHandle, id: &str) -> Option<Request> {
    let desktop = desktop(app);
    let state = desktop.roles.lock().unwrap();
    state.pending.iter().find(|r| r.id == id).cloned()
}

fn on_toast(app: &AppHandle, arguments: &str) {
    let Some(action) = roles::parse_action(arguments) else {
        return;
    };
    let id = match &action {
        Action::Approve(id) | Action::Deny(id) | Action::Review(id) => id.clone(),
    };
    match roles::from_toast(action, find(app, &id).as_ref()) {
        Some(Action::Approve(id)) => {
            if let Err(e) = decide(app, &id, true, Some(60)) {
                notice(app, &format!("Could not approve: {e}"));
            }
        }
        Some(Action::Deny(id)) => {
            if let Err(e) = decide(app, &id, false, None) {
                notice(app, &format!("Could not deny: {e}"));
            }
        }
        Some(Action::Review(id)) => open(app, Some(&id)),
        None => notice(app, "That request is no longer waiting."),
    }
}

fn decide(app: &AppHandle, id: &str, approve: bool, minutes: Option<i32>) -> Result<(), String> {
    let request = find(app, id).ok_or("this request is no longer waiting")?;
    let body = serde_json::json!({
        "workspace_id": request.workspace_id,
        "approve": approve,
        "minutes": if approve { minutes } else { None },
    })
    .to_string();
    let path = format!("/agent/local/role-requests/{}/decision", request.id);
    let outcome = call(app, "POST", &path, Some(&body));
    log(
        app,
        &format!(
            "decided {} approve={approve} -> {:?}",
            request.id,
            outcome.as_ref().map(|o| o.0)
        ),
    );
    // Whatever happened, the list is fresh again soon; drop this one now.
    if let Some(list) = fetch(app) {
        sync(app, list);
    }
    match outcome {
        Some((200, _)) => Ok(()),
        Some((404 | 409, _)) => Err("it was already decided or has expired".into()),
        Some((status, _)) => Err(format!("the AIDrive API refused it (HTTP {status})")),
        None => Err("the AIDrive API is not answering".into()),
    }
}

/// The confirm window for one request, or the oldest waiting one.
pub fn open(app: &AppHandle, id: Option<&str>) {
    let request = match id {
        Some(id) => find(app, id),
        None => desktop(app).roles.lock().unwrap().pending.first().cloned(),
    };
    let Some(request) = request else { return };
    let title = format!(
        "{} - Approve {} access",
        brand::name(),
        if request.grand() { "grand" } else { "medium" }
    );
    let url = format!("role.html?id={}", request.id);
    if let Some(existing) = app.get_webview_window(LABEL) {
        let _ = existing.close();
    }
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(url.into()))
        .title(title)
        .inner_size(560.0, 600.0)
        .resizable(false)
        .always_on_top(true)
        .center()
        .focused(true)
        .build();
    if let Err(e) = built {
        notice(app, &format!("Could not open the review window: {e}"));
    }
}

fn only_role_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == LABEL {
        Ok(())
    } else {
        Err("not available here".into())
    }
}

#[tauri::command]
pub fn role_request(app: AppHandle, window: WebviewWindow, id: String) -> Result<Request, String> {
    only_role_window(&window)?;
    find(&app, &id).ok_or_else(|| "This request is no longer waiting.".into())
}

#[tauri::command]
pub async fn role_decide(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    approve: bool,
    duration: Option<String>,
) -> Result<(), String> {
    only_role_window(&window)?;
    let minutes = match (approve, duration.as_deref()) {
        (true, Some(choice)) => roles::duration_minutes(choice)?,
        (true, None) => return Err("choose a duration".into()),
        (false, _) => None,
    };
    tauri::async_runtime::spawn_blocking(move || decide(&app, &id, approve, minutes))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn role_close(window: WebviewWindow) -> Result<(), String> {
    only_role_window(&window)?;
    window.close().map_err(|e| e.to_string())
}
