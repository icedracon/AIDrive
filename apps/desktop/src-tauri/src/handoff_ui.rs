// The live side of handoffs.rs: asks the local API every ten seconds for the
// handoffs waiting in the spaces this computer's owner owns, shows a Windows
// notification for each new one, hides the ones decided elsewhere, and keeps
// the tray count. Approve goes to the API with the owner device token (the
// same decide_handoff as the desk); Review opens the desk for that project.
use crate::{
    desktop,
    handoffs::{self, Action, Handoff},
    role_ui, supervisor,
};
use std::{collections::HashMap, thread, time::Duration};
use tauri::AppHandle;
use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager},
    core::{HSTRING, IInspectable, Interface},
};

const POLL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct State {
    pending: Vec<Handoff>,
    // Kept alive so a click on a toast still reaches this app.
    toasts: HashMap<String, ToastNotification>,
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

fn fetch(app: &AppHandle) -> Option<Vec<Handoff>> {
    #[derive(serde::Deserialize)]
    struct List {
        handoffs: Vec<Handoff>,
    }
    match role_ui::call(app, "GET", "/agent/local/handoffs", None)? {
        (200, body) => serde_json::from_str::<List>(&body).ok().map(|l| l.handoffs),
        _ => None,
    }
}

fn sync(app: &AppHandle, list: Vec<Handoff>) {
    let desktop = desktop(app);
    let mut state = desktop.handoffs.lock().unwrap();
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
        desktop.notifier.aumid(),
    ));
    state.toasts.retain(|id, toast| {
        let keep = list.iter().any(|h| &h.id == id);
        if !keep && let Ok(n) = &notifier {
            let _ = n.Hide(&*toast);
        }
        keep
    });
    for handoff in &list {
        if state.toasts.contains_key(&handoff.id) {
            continue;
        }
        match show(app, handoff) {
            Ok(toast) => {
                role_ui::log(
                    app,
                    &format!(
                        "shown handoff {} approvable={}",
                        handoff.id,
                        handoff.approvable()
                    ),
                );
                state.toasts.insert(handoff.id.clone(), toast);
            }
            Err(e) => role_ui::log(app, &format!("show failed handoff {}: {e}", handoff.id)),
        }
    }
    let count = list.len();
    state.pending = list;
    drop(state);
    crate::set_waiting_handoffs(app, count);
}

fn show(app: &AppHandle, handoff: &Handoff) -> windows::core::Result<ToastNotification> {
    let desktop = desktop(app);
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(handoffs::toast_xml(
        handoff,
        desktop.notifier.icon(),
    )))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    toast.SetTag(&HSTRING::from(handoff.id.as_str()))?;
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
                role_ui::log(&app, &format!("activated {arguments}"));
                on_toast(&app, &arguments)
            });
            Ok(())
        },
    ))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(desktop.notifier.aumid()))?
        .Show(&toast)?;
    Ok(toast)
}

fn find(app: &AppHandle, id: &str) -> Option<Handoff> {
    let desktop = desktop(app);
    let state = desktop.handoffs.lock().unwrap();
    state.pending.iter().find(|h| h.id == id).cloned()
}

fn on_toast(app: &AppHandle, arguments: &str) {
    let Some(action) = handoffs::parse_action(arguments) else {
        return;
    };
    let id = match &action {
        Action::Approve(id) | Action::Review(id) => id.clone(),
    };
    let found = find(app, &id);
    match handoffs::from_toast(action, found.as_ref()) {
        Some(Action::Approve(_)) => {
            if let Err(e) = approve(app, found.as_ref().expect("from_toast checked it")) {
                role_ui::notice(app, &format!("Could not approve: {e}"));
            }
        }
        Some(Action::Review(_)) => {
            let fragment = found.as_ref().map(handoffs::review_fragment);
            crate::open_dashboard_at(app, fragment);
        }
        None => role_ui::notice(app, "That handoff is no longer waiting."),
    }
}

fn approve(app: &AppHandle, handoff: &Handoff) -> Result<(), String> {
    let body = serde_json::json!({ "workspace_id": handoff.workspace_id, "decision": "approved" })
        .to_string();
    let path = format!("/agent/local/handoffs/{}/decision", handoff.id);
    let outcome = role_ui::call(app, "POST", &path, Some(&body));
    role_ui::log(
        app,
        &format!(
            "decided handoff {} approved -> {:?}",
            handoff.id,
            outcome.as_ref().map(|o| o.0)
        ),
    );
    // Whatever happened, the list is fresh again soon; drop this one now.
    if let Some(list) = fetch(app) {
        sync(app, list);
    }
    match outcome {
        Some((200, _)) => Ok(()),
        Some((409, body)) if body.contains("stale_sources") => {
            Err("a source changed since the handoff; open Review to see it".into())
        }
        Some((404 | 409, _)) => Err("it was already decided".into()),
        Some((status, _)) => Err(format!("the AIDrive API refused it (HTTP {status})")),
        None => Err("the AIDrive API is not answering".into()),
    }
}

/// The tray line with only handoffs waiting: the desk of the oldest one.
pub fn open_oldest(app: &AppHandle) {
    let fragment = {
        let desktop = desktop(app);
        let state = desktop.handoffs.lock().unwrap();
        state.pending.first().map(handoffs::review_fragment)
    };
    crate::open_dashboard_at(app, fragment);
}
