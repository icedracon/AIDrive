// AIDrive Desktop as a library: `run` is the whole app; an app that embeds
// it passes its own Tauri context and `Extension` (see extension.rs).
mod autostart;
pub mod brand;
mod connect_ui;
mod diagnose;
pub mod extension;
mod firststart;
mod handoff_ui;
mod handoffs;
mod icons;
pub mod import;
mod import_ui;
mod instance;
mod probe;
mod role_ui;
mod roles;
mod signin;
pub mod stack;
pub mod supervisor;
mod win;

use extension::{Domain, Event, Extension, Host};
use stack::{Config, Paths};
use std::{
    env,
    os::windows::process::CommandExt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};
use supervisor::{State, Status, Supervisor};
use tauri::{
    AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

pub(crate) const STOP_TIMEOUT: Duration = Duration::from_secs(90);

// A start that cannot go on: a message box, and the first-start report while
// AIDrive has never started healthy here.
fn fatal(data: &std::path::Path, message: &str) {
    let mut text = message.to_owned();
    if let Some(report) = firststart::FirstStart::open(data) {
        report.fail(message, Some(&data.join("logs")));
        if let Some(file) = firststart::report_path() {
            text.push_str(&format!(
                "\n\nDetails for the person who gave you {}: {}",
                brand::name(),
                file.display()
            ));
        }
    }
    win::error_box(&text);
}

// Windows 11 has the WebView2 Runtime; Windows 10 may not. Microsoft's own
// check: a version under EdgeUpdate's client key, per machine or per user.
fn webview2_installed() -> bool {
    const CLIENT: &str = r"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
    let usable = |v: Option<String>| v.is_some_and(|v| !v.is_empty() && v != "0.0.0.0");
    usable(win::machine_value(
        &format!(r"SOFTWARE\WOW6432Node\{CLIENT}"),
        "pv",
    )) || usable(win::machine_value(&format!(r"SOFTWARE\{CLIENT}"), "pv"))
        || usable(win::user_value(&format!(r"Software\{CLIENT}"), "pv"))
}

// %LOCALAPPDATA%\<identifier>, which is also the folder the uninstaller's
// "delete app data" checkbox removes.
fn data_dir(identifier: &str) -> Option<PathBuf> {
    if let Some(dir) = env::var_os("AIDRIVE_DESKTOP_DATA_DIR") {
        return Some(dir.into());
    }
    env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(identifier))
}

// The services this app runs and where; replaced when an existing AIDrive
// is imported.
struct Running {
    paths: Paths,
    config: Config,
    supervisor: Supervisor,
}

pub(crate) struct Desktop {
    running: Mutex<Running>,
    extension: Arc<dyn Extension>,
    import_progress: Mutex<import_ui::Progress>,
    tray: TrayIcon,
    status_item: MenuItem<tauri::Wry>,
    autostart_item: CheckMenuItem<tauri::Wry>,
    host: Host,
    last_light: Mutex<Option<icons::Light>>,
    // The bundled "starting" page, as the webview addresses it.
    splash: Option<Url>,
    // The owner asked for the dashboard before the services were ready.
    waiting_to_open: AtomicBool,
    quitting: AtomicBool,
    // Until the first healthy start: the report a pilot user sends back.
    first_start: Option<firststart::FirstStart>,
    // Role requests waiting for the owner: the tray line shows only while
    // some wait.
    roles: Mutex<role_ui::State>,
    // Handoffs waiting for the owner's decision, shown as notifications too.
    handoffs: Mutex<handoff_ui::State>,
    waiting_handoffs: AtomicUsize,
    // Where the dashboard should land once signed in (a project's desk).
    open_at: Mutex<Option<String>>,
    notifier: role_ui::Notifier,
    menu: Menu<tauri::Wry>,
    waiting_item: MenuItem<tauri::Wry>,
    waiting: AtomicUsize,
    last_summary: Mutex<String>,
}

impl Desktop {
    pub(crate) fn paths(&self) -> Paths {
        self.running.lock().unwrap().paths.clone()
    }
    pub(crate) fn config(&self) -> Config {
        self.running.lock().unwrap().config
    }
    pub(crate) fn supervisor(&self) -> Supervisor {
        self.running.lock().unwrap().supervisor.clone()
    }
}

fn start_supervisor(
    app: &AppHandle,
    paths: &Paths,
    config: Config,
    extension: &Arc<dyn Extension>,
) -> Supervisor {
    let handle = app.clone();
    let mut services = stack::services(paths, config);
    services.extend(extension.services(paths, &config));
    Supervisor::start(services, move |statuses| on_status(&handle, statuses))
}

// After an import: the same app, now running the adopted install.
pub(crate) fn restart_stack(app: &AppHandle, paths: Paths, config: Config) {
    let desktop = desktop(app);
    let supervisor = start_supervisor(app, &paths, config, &desktop.extension);
    *desktop.running.lock().unwrap() = Running {
        paths,
        config,
        supervisor,
    };
}

pub fn run(context: tauri::Context<tauri::Wry>, extension: Arc<dyn Extension>) {
    let args: Vec<String> = env::args().skip(1).collect();
    let quit = args.iter().any(|a| a == "--quit");
    let import = args
        .iter()
        .position(|a| a == "--import")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let hidden = args.iter().any(|a| a == autostart::ARG);
    win::no_error_dialogs();
    let open_import = args.iter().any(|a| a == "--open-import");
    brand::set(context.config().product_name.as_deref());
    let product = brand::name();
    let Some(data) = data_dir(&context.config().identifier) else {
        win::error_box(&format!(
            "{product} cannot find your local app data folder (LOCALAPPDATA)."
        ));
        return;
    };
    let _primary = match instance::acquire(&data) {
        Ok(instance::Instance::Primary(primary)) => primary,
        Ok(instance::Instance::Secondary) if import.is_some() => {
            import_log(
                &data,
                &format!(
                    "Quit {product} first: it is running, and the import needs its services stopped."
                ),
            );
            std::process::exit(1);
        }
        Ok(instance::Instance::Secondary) => {
            let (request, wait) = if quit {
                ("quit", STOP_TIMEOUT)
            } else if open_import {
                ("import", Duration::from_secs(5))
            } else {
                ("show", Duration::from_secs(5))
            };
            if let Err(e) = instance::send(&data, request, wait)
                && !quit
            {
                win::error_box(&format!(
                    "{product} is already running but did not answer: {e}"
                ));
            }
            return;
        }
        Err(e) => {
            win::error_box(&e);
            return;
        }
    };
    if quit {
        return;
    }
    if let Some(request) = import {
        std::process::exit(match import_from_file(&data, &request) {
            Ok(()) => 0,
            Err(e) => {
                import_log(&data, &format!("Import failed: {e}"));
                1
            }
        });
    }
    // What a clean Windows can lack, said before anything else tries to run.
    if win::elevated() {
        fatal(
            &data,
            &format!(
                "{product} was started as administrator, and its database refuses to run that way. \
                 Close it and start {product} normally from the Start menu."
            ),
        );
        return;
    }
    if !webview2_installed() {
        fatal(
            &data,
            &format!(
                "The Microsoft Edge WebView2 Runtime is missing; {product}'s window needs it. \
                 Install the \"Evergreen Bootstrapper\" from \
                 https://developer.microsoft.com/microsoft-edge/webview2/ and start {product} again."
            ),
        );
        return;
    }
    let report_data = data.clone();
    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            import_ui::import_candidate,
            import_ui::import_progress,
            import_ui::import_start,
            import_ui::import_open,
            import_ui::import_close,
            role_ui::role_request,
            role_ui::role_decide,
            role_ui::role_close
        ])
        .setup(move |app| {
            setup(
                app.handle(),
                data.clone(),
                hidden || open_import,
                extension.clone(),
            )
            .map(|()| {
                if open_import {
                    import_ui::open(app.handle());
                }
            })
            .map_err(|e| {
                fatal(&data, &format!("{} could not start: {e}", brand::name()));
                e.into()
            })
        })
        .build(context);
    let app = match app {
        Ok(app) => app,
        Err(e) => {
            fatal(
                &report_data,
                &format!("{product} could not start its window system: {e}"),
            );
            return;
        }
    };
    app.run(|app, event| {
        if let RunEvent::Exit = event
            && let Some(desktop) = app.try_state::<Arc<Desktop>>()
        {
            desktop.supervisor().stop(STOP_TIMEOUT);
        }
    });
}

fn import_log(data: &std::path::Path, line: &str) {
    use std::io::Write;
    let logs = data.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs.join("import.log"))
    {
        let _ = writeln!(f, "{line}");
    }
}

// `AIDrive.exe --import <request.json>`: the import without a window, for
// administrators and tests. The request holds passwords, so it is deleted
// once read.
fn import_from_file(data: &std::path::Path, request: &std::path::Path) -> Result<(), String> {
    let text = std::fs::read_to_string(request)
        .map_err(|e| format!("cannot read {}: {e}", request.display()))?;
    let _ = std::fs::remove_file(request);
    let req: import::Request = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not a valid request: {e}", request.display()))?;
    let stack = match env::var_os("AIDRIVE_DESKTOP_STACK_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => plain(env::current_exe().map_err(|e| e.to_string())?)
            .parent()
            .map(|d| d.join("stack"))
            .ok_or("cannot find the AIDrive programs")?,
    };
    let paths = Paths::load(data.to_owned(), stack)?;
    import::run(&paths, &req, &|line| import_log(data, line)).map(|_| ())
}

fn stack_dir(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = env::var_os("AIDRIVE_DESKTOP_STACK_DIR") {
        return Ok(dir.into());
    }
    let dir = plain(
        app.path()
            .resource_dir()
            .map_err(|e| e.to_string())?
            .join("stack"),
    );
    if dir.join("bin").join("aidrive-api.exe").is_file() {
        Ok(dir)
    } else {
        Err(format!(
            "the AIDrive programs are missing from {}; reinstall {}",
            dir.display(),
            brand::name()
        ))
    }
}

// Tauri gives the resource folder as a verbatim path (\\?\C:\...). initdb
// finds postgres.exe through its own path and fails on that form, so the
// programs get the ordinary one.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => path,
    }
}

fn setup(
    app: &AppHandle,
    data: PathBuf,
    hidden: bool,
    extension: Arc<dyn Extension>,
) -> Result<(), String> {
    let paths = Paths::load(data, stack_dir(app)?)?;
    let config = Config::load_or_create(&paths)?;
    let policy = config
        .overlays
        .unwrap_or_else(|| extension.overlays_by_policy());
    let host = Host::new(extension.clone(), app.clone(), policy);

    let labels = brand::Labels::current();
    let status_item = MenuItem::with_id(app, "status", &labels.starting, false, None::<&str>)
        .map_err(|e| e.to_string())?;
    let open = MenuItem::with_id(app, "open", &labels.open, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let restart = MenuItem::with_id(app, "restart", "Restart services", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let autostart_item = CheckMenuItem::with_id(
        app,
        "autostart",
        "Start with Windows",
        true,
        autostart::enabled(),
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    // Only an extension with overlays has anything to quiet.
    let quiet = CheckMenuItem::with_id(app, "quiet", "Quiet mode", policy, false, None::<&str>)
        .map_err(|e| e.to_string())?;
    // Offered only while there is an existing AIDrive to import.
    let import_item = MenuItem::with_id(
        app,
        "import",
        "Import my existing AIDrive",
        true,
        None::<&str>,
    )
    .map_err(|e| e.to_string())?;
    let waiting_item = MenuItem::with_id(app, "requests", "Requests waiting", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let logs = MenuItem::with_id(app, "logs", "Show logs", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let quit = MenuItem::with_id(app, "quit", &labels.quit, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let separator = || PredefinedMenuItem::separator(app).map_err(|e| e.to_string());
    let separator_a = separator()?;
    let separator_b = separator()?;
    let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        vec![&status_item, &separator_a, &open, &restart, &autostart_item];
    if policy {
        items.push(&quiet);
    }
    if import_ui::available(&paths) {
        items.push(&import_item);
    }
    items.push(&logs);
    items.push(&separator_b);
    items.push(&quit);
    let menu = Menu::with_items(app, &items).map_err(|e| e.to_string())?;
    let tray = TrayIconBuilder::with_id("main")
        .icon(icons::tray(icons::Light::Amber))
        .tooltip(&labels.window_title)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| menu_event(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_dashboard(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;

    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title(&labels.window_title)
        .inner_size(1280.0, 840.0)
        .min_inner_size(720.0, 480.0)
        .visible(false)
        // Tauri's native drag-and-drop handler takes file drops on Windows,
        // so the dashboard's own drop zone would never receive them.
        .disable_drag_drop_handler()
        .build()
        .map_err(|e| e.to_string())?;
    // Closing the window keeps AIDrive running in the tray, like other
    // desktop assistants; Quit is in the tray menu.
    let splash = window.url().ok();
    let hide = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = hide.hide();
        }
    });

    let icon = extension
        .notification_icon()
        .unwrap_or(include_bytes!("../icons/128x128.png"));
    let notifier = role_ui::notifier(&app.config().identifier, &paths, icon);
    let supervisor = start_supervisor(app, &paths, config, &extension);
    let desktop = Arc::new(Desktop {
        running: Mutex::new(Running {
            paths: paths.clone(),
            config,
            supervisor,
        }),
        extension: extension.clone(),
        import_progress: Mutex::new(import_ui::Progress::default()),
        tray,
        status_item,
        autostart_item,
        host: host.clone(),
        last_light: Mutex::new(None),
        splash,
        waiting_to_open: AtomicBool::new(false),
        quitting: AtomicBool::new(false),
        first_start: firststart::FirstStart::open(&paths.data),
        roles: Mutex::new(role_ui::State::default()),
        handoffs: Mutex::new(handoff_ui::State::default()),
        waiting_handoffs: AtomicUsize::new(0),
        open_at: Mutex::new(None),
        notifier,
        menu,
        waiting_item,
        waiting: AtomicUsize::new(0),
        last_summary: Mutex::new(String::new()),
    });
    app.manage(desktop);

    let handle = app.clone();
    instance::listen(&paths.data, move |request, answer| match request {
        "show" => {
            open_dashboard(&handle);
            answer();
        }
        "quit" => {
            stop_services(&handle);
            answer();
            handle.exit(0);
        }
        "import" => {
            import_ui::open(&handle);
            answer();
        }
        _ => answer(),
    })?;
    if policy {
        watch_fullscreen(host.clone());
    }
    role_ui::watch(app.clone());
    handoff_ui::watch(app.clone());
    extension.setup(app, &host)?;
    if !hidden {
        open_dashboard(app);
    }
    Ok(())
}

// Overlays step aside for meetings, games and presentations.
fn watch_fullscreen(host: Host) {
    thread::spawn(move || {
        loop {
            host.set_fullscreen(win::fullscreen_in_front());
            thread::sleep(Duration::from_secs(2));
        }
    });
}

pub(crate) fn desktop(app: &AppHandle) -> Arc<Desktop> {
    app.state::<Arc<Desktop>>().inner().clone()
}

fn light(statuses: &[Status]) -> icons::Light {
    if supervisor::all_healthy(statuses) {
        icons::Light::Green
    } else if statuses
        .iter()
        .any(|s| matches!(s.state, State::Failing(_)))
    {
        icons::Light::Red
    } else {
        icons::Light::Amber
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

fn on_status(app: &AppHandle, statuses: &[Status]) {
    let Some(desktop) = app.try_state::<Arc<Desktop>>().map(|d| d.inner().clone()) else {
        return;
    };
    if desktop.quitting.load(Ordering::SeqCst) {
        return;
    }
    let summary = supervisor::summary(statuses);
    let now = light(statuses);
    let before = desktop.last_light.lock().unwrap().replace(now);
    if before != Some(now) && now != icons::Light::Amber {
        let healthy = now == icons::Light::Green;
        desktop.host.emit(Event {
            domain: Domain::Outage,
            kind: if healthy {
                "services_healthy"
            } else {
                "services_failing"
            }
            .into(),
            summary: summary.clone(),
        });
    }
    let _ = desktop.tray.set_icon(Some(icons::tray(now)));
    *desktop.last_summary.lock().unwrap() = if now == icons::Light::Green {
        summary.clone()
    } else {
        brand::Labels::current().tooltip(&summary)
    };
    refresh_tooltip(&desktop);
    let _ = desktop.status_item.set_text(clip(&summary, 90));
    if let Some(report) = &desktop.first_start {
        match now {
            icons::Light::Green => report.ok(),
            icons::Light::Red => report.fail(&summary, Some(&desktop.paths().logs())),
            icons::Light::Amber => {}
        }
    }
    if supervisor::all_healthy(statuses) {
        // The installer's "connect the assistants" choice, once per run.
        connect_ui::on_healthy(app);
        if desktop.waiting_to_open.swap(false, Ordering::SeqCst) {
            sign_in(app.clone());
        }
    } else {
        splash_status(app, &summary);
    }
}

// Windows cuts tray tooltips at 127 characters; the waiting count goes first
// so it is never the part cut.
fn refresh_tooltip(desktop: &Desktop) {
    let status = desktop.last_summary.lock().unwrap().clone();
    let tooltip = match handoffs::waiting(
        desktop.waiting_handoffs.load(Ordering::SeqCst),
        desktop.waiting.load(Ordering::SeqCst),
    ) {
        Some(line) => format!("{line} · {status}"),
        None => status,
    };
    let _ = desktop.tray.set_tooltip(Some(clip(&tooltip, 120)));
}

// The tray line "N requests waiting", right under the status line.
pub(crate) fn set_waiting(app: &AppHandle, count: usize) {
    let desktop = desktop(app);
    let before = desktop.waiting.swap(count, Ordering::SeqCst)
        + desktop.waiting_handoffs.load(Ordering::SeqCst);
    show_waiting(&desktop, before);
}

// The same tray line and tooltip count, for handoffs.
pub(crate) fn set_waiting_handoffs(app: &AppHandle, count: usize) {
    let desktop = desktop(app);
    let before = desktop.waiting_handoffs.swap(count, Ordering::SeqCst)
        + desktop.waiting.load(Ordering::SeqCst);
    show_waiting(&desktop, before);
}

fn show_waiting(desktop: &Desktop, before: usize) {
    let handoffs = desktop.waiting_handoffs.load(Ordering::SeqCst);
    let requests = desktop.waiting.load(Ordering::SeqCst);
    match handoffs::waiting(handoffs, requests) {
        Some(line) => {
            let _ = desktop.waiting_item.set_text(line);
            if before == 0 {
                let _ = desktop.menu.insert(&desktop.waiting_item, 1);
            }
        }
        None if before > 0 => {
            let _ = desktop.menu.remove(&desktop.waiting_item);
        }
        None => {}
    }
    refresh_tooltip(desktop);
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

fn on_dashboard(window: &WebviewWindow, config: &Config) -> bool {
    window.url().is_ok_and(|url| {
        url.scheme() == "http"
            && url.host_str() == Some("localhost")
            && url.port() == Some(config.api_port)
    })
}

fn splash_status(app: &AppHandle, text: &str) {
    let desktop = desktop(app);
    if let Some(window) = window(app)
        && !on_dashboard(&window, &desktop.config())
    {
        let text = serde_json::to_string(text).unwrap_or_default();
        let _ = window.eval(format!("window.setStatus && window.setStatus({text})"));
    }
}

pub(crate) fn open_dashboard(app: &AppHandle) {
    open_dashboard_at(app, None);
}

/// The dashboard at a place in it (a URL fragment such as a project's desk).
/// Signed in already: the window goes there now; otherwise sign-in carries the
/// fragment through its one-time link, whose redirect keeps it.
pub(crate) fn open_dashboard_at(app: &AppHandle, fragment: Option<String>) {
    let desktop = desktop(app);
    let Some(window) = window(app) else { return };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    if on_dashboard(&window, &desktop.config()) {
        if let (Some(fragment), Ok(mut url)) = (fragment, window.url()) {
            url.set_fragment(Some(&fragment));
            let _ = window.navigate(url);
        }
        return;
    }
    *desktop.open_at.lock().unwrap() = fragment;
    let statuses = desktop.supervisor().statuses();
    if supervisor::all_healthy(&statuses) {
        sign_in(app.clone());
    } else {
        desktop.waiting_to_open.store(true, Ordering::SeqCst);
        splash_status(app, &supervisor::summary(&statuses));
    }
}

// Network calls stay off the UI thread.
fn sign_in(app: AppHandle) {
    thread::spawn(move || {
        let desktop = desktop(&app);
        splash_status(&app, "Signing you in");
        match signin::login_url(&desktop.paths(), desktop.config().api_port) {
            Ok(url) => {
                let parsed = Url::parse(&url).ok().filter(|u| {
                    u.host_str() == Some("localhost") && u.port() == Some(desktop.config().api_port)
                });
                match (window(&app), parsed) {
                    (Some(window), Some(mut url)) => {
                        if let Some(fragment) = desktop.open_at.lock().unwrap().take() {
                            url.set_fragment(Some(&fragment));
                        }
                        let _ = window.navigate(url);
                    }
                    _ => splash_status(
                        &app,
                        "The AIDrive API returned an unexpected sign-in address",
                    ),
                }
            }
            Err(e) => splash_status(&app, &format!("Could not sign you in: {e}")),
        }
    });
}

fn stop_services(app: &AppHandle) {
    let desktop = desktop(app);
    desktop.quitting.store(true, Ordering::SeqCst);
    let labels = brand::Labels::current();
    let _ = desktop.tray.set_tooltip(Some(labels.tooltip("stopping")));
    let _ = desktop.status_item.set_text(&labels.stopping);
    if let Some(window) = window(app) {
        let _ = window.hide();
    }
    desktop.supervisor().stop(STOP_TIMEOUT);
}

fn menu_event(app: &AppHandle, id: &str) {
    let desktop = desktop(app);
    match id {
        "open" => open_dashboard(app),
        "restart" => {
            if let Some(window) = window(app) {
                let visible = window.is_visible().unwrap_or(false);
                if let (true, Some(splash)) = (visible, desktop.splash.clone()) {
                    let _ = window.navigate(splash);
                    desktop.waiting_to_open.store(true, Ordering::SeqCst);
                }
            }
            desktop.supervisor().restart();
        }
        "autostart" => {
            let wanted = !autostart::enabled();
            if let Err(e) = autostart::set(wanted) {
                let _ = desktop.status_item.set_text(clip(&e, 90));
            }
            let _ = desktop.autostart_item.set_checked(autostart::enabled());
        }
        "quiet" => desktop.host.set_quiet(!desktop.host.signals().quiet),
        "import" => import_ui::open(app),
        "requests" => {
            let app = app.clone();
            // Role requests first (they need the confirm window); with only
            // handoffs waiting, the desk of the oldest one.
            if desktop.waiting.load(Ordering::SeqCst) > 0 {
                thread::spawn(move || role_ui::open(&app, None));
            } else {
                handoff_ui::open_oldest(&app);
            }
        }
        "logs" => {
            let logs = desktop.paths().logs();
            let _ = std::fs::create_dir_all(&logs);
            // The newest log is the one that just recorded a failure.
            let newest = std::fs::read_dir(&logs).ok().and_then(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
                    .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
                    .map(|e| e.path())
            });
            let mut explorer = crate::win::hidden("explorer.exe");
            match newest {
                Some(file) => explorer.raw_arg(format!("/select,\"{}\"", file.display())),
                None => explorer.arg(&logs),
            };
            let _ = explorer.spawn();
        }
        "quit" => {
            let app = app.clone();
            thread::spawn(move || {
                stop_services(&app);
                app.exit(0);
            });
        }
        _ => {}
    }
}
