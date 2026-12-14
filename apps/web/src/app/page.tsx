"use client";

import { useEffect, useRef, useState } from "react";
import { House, FolderSimple, SquaresFour, Cube, GearSix, MagnifyingGlass, Plus, ArrowRight, CloudArrowUp, FileText, Sparkle, ChatsCircle, Code, Graph, ShieldCheck, Pulse, ClockCounterClockwise, CalendarBlank, CaretUpDown, Check } from "@phosphor-icons/react";
import { requestSignOut } from "../lib/session.mjs";
import AgentAccess from "./agent-access";
import FilesPanel, { confirmFileNavigation } from "./files-panel";
import HandoffsPanel from "./handoffs-panel";
import ActivityPanel from "./activity-panel";
import SessionsPanel from "./sessions-panel";
import KnowledgePanel from "./knowledge-panel";
import MessagesPanel from "./messages-panel";
import ReviewPanel from "./review-panel";
import WorkspaceConsole from "./workspace-console";
import RelayDesk from "./relay-desk";
import PresenceStrip from "./presence-strip";
import { BrowserSignin, SigninApprovals } from "./browser-signin";
import { MORE, PRIMARY, moreViews, viewFromHash } from "../lib/navigation.mjs";
import MapPanel from "./map/map-panel";
import ProjectGallery, { isProjectSummary, type ProjectSummary } from "./project-gallery";
import ProjectMark from "./project-mark";
import styles from "./shell.module.css";

function Icon({ name }: { name: string }) {
  const icons = { home: House, drive: FolderSimple, spaces: SquaresFour, memory: Cube, settings: GearSix, search: MagnifyingGlass, plus: Plus, arrow: ArrowRight, cloud: CloudArrowUp, file: FileText, spark: Sparkle, chat: ChatsCircle, handoff: Code, map: Graph, review: ShieldCheck, activity: Pulse, sessions: ClockCounterClockwise, calendar: CalendarBlank };
  const Component = icons[name as keyof typeof icons] || FolderSimple;
  return <Component size={20} weight="regular" aria-hidden="true" />;
}

type ApiStatus = "checking" | "ready" | "degraded" | "offline";

const apiLabels: Record<ApiStatus, string> = {
  checking: "Checking API",
  ready: "API and database ready",
  degraded: "API up, database not ready",
  offline: "API offline",
};

type SessionUser = { id: string; email: string };
type AuthState = { phase: "loading" } | { phase: "signed-out" } | { phase: "signed-in"; user: SessionUser; local?: boolean } | { phase: "unavailable"; reason?: string } | { phase: "local-signin"; expired?: boolean };

const authErrors: Record<string, string> = {
  invalid_credentials: "Email or password is incorrect.",
  email_taken: "An account with this email already exists.",
  invalid_email: "Enter a valid email address.",
  password_too_short: "Use at least 15 characters.",
  password_too_long: "Use at most 256 characters.",
  password_blocklisted: "Choose a less common password that does not contain your email.",
  signup_disabled: "Account creation is disabled on this server.",
  cross_origin_request: "The request was blocked as cross-origin.",
  unavailable: "The server cannot reach its database. Try again shortly.",
};

function AuthPanel({ auth, signup, onChange }: { auth: AuthState; signup: boolean; onChange: (next: AuthState) => void }) {
  const [reauth, setReauth] = useState(false);
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function submit(path: "login" | "register") {
    setBusy(true);
    setError(null);
    try {
      const response = await fetch(`/api/auth/${path}`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ email: reauth && auth.phase === "signed-in" ? auth.user.email : email, password }),
      });
      const body = await response.json().catch(() => null);
      if (response.ok && body?.user) {
        if (reauth && auth.phase === "signed-in" && body.user.id !== auth.user.id) {
          setError("The renewed session belongs to another account. Reload after saving your drafts locally.");
          return;
        }
        setPassword("");
        setReauth(false);
        onChange({ phase: "signed-in", user: body.user });
      } else {
        setError(authErrors[body?.error] ?? "Something went wrong. Nothing was saved.");
      }
    } catch {
      setError("The API is unreachable.");
    } finally {
      setBusy(false);
    }
  }

  async function signOut() {
    if (!confirmFileNavigation()) return;
    setBusy(true);
    setError(null);
    try {
      if (!await requestSignOut()) {
        setError("Sign-out could not be confirmed. Retry to finish signing out.");
        return;
      }
      onChange({ phase: "signed-out" });
    } finally {
      setBusy(false);
    }
  }

  if (auth.phase === "loading") return <section className="auth-card" aria-busy="true"><p>Checking your session…</p></section>;
  if (auth.phase === "local-signin") return <BrowserSignin expired={auth.expired} />;
  if (auth.phase === "unavailable") return <section className="auth-card"><p role="alert">{auth.reason ?? "Sign-in is unavailable: the API or database is not ready."}</p></section>;
  if (auth.phase === "signed-in" && auth.local) {
    // Local install: this computer's account is the owner, signed in through `aidrive open`.
    return (
      <section className="auth-card signed-in" aria-label="Account">
        <p>On this computer as <strong>{auth.user.email}</strong></p>
        <p className="auth-hint">This browser stays signed in for 7 days; after that it asks for a code you approve in AIDrive.</p>
        {error && <p className="auth-error" role="alert">{error}</p>}
      </section>
    );
  }
  if (auth.phase === "signed-in" && !reauth) {
    return (
      <section className="auth-card signed-in" aria-label="Account">
        <p>Signed in as <strong>{auth.user.email}</strong></p>
        <button className="secondary-button" type="button" onClick={() => setReauth(true)}>Sign in again without closing drafts</button>
        <button className="secondary-button" type="button" onClick={signOut} disabled={busy}>Sign out</button>
        {error && <p className="auth-error" role="alert">{error}</p>}
      </section>
    );
  }
  return (
    <section className="auth-card" aria-labelledby="auth-title">
      <h2 id="auth-title">Sign in to your workspace</h2>
      <form onSubmit={(event) => { event.preventDefault(); submit("login"); }}>
        <label>Email<input type="email" autoComplete="username" required readOnly={reauth} value={reauth && auth.phase === "signed-in" ? auth.user.email : email} onChange={(e) => setEmail(e.target.value)} /></label>
        <label>Password<input type="password" autoComplete="current-password" required minLength={15} maxLength={256} value={password} onChange={(e) => setPassword(e.target.value)} /></label>
        <div className="auth-actions">
          <button className="primary-button" type="submit" disabled={busy}>{busy ? "Working…" : "Sign in"}</button>
          {!reauth && signup && <button className="secondary-button" type="button" disabled={busy} onClick={(event) => { if (event.currentTarget.form?.reportValidity()) submit("register"); }}>Create account</button>}
          {reauth && <button className="secondary-button" type="button" disabled={busy} onClick={() => { setPassword(""); setReauth(false); }}>Cancel</button>}
        </div>
        <p className="auth-hint">Passwords need at least 15 characters. No other rules.</p>
        {error && <p className="auth-error" role="alert">{error}</p>}
      </form>
    </section>
  );
}

type Workspace = { id: string; name: string; role: string };

const workspaceErrors: Record<string, string> = {
  invalid_name: "Use 1 to 120 characters.",
  unauthenticated: "Your session ended. Sign in again.",
  cross_origin_request: "The request was blocked as cross-origin.",
  unavailable: "The server cannot reach its database. Nothing was saved.",
};

function WorkspacesPanel({ nameInput, view, onWorkspaceChange, currentEmail, activeWorkspace, onDirectoryChange }: { currentEmail: string; nameInput: React.RefObject<HTMLInputElement | null>; view: string; activeWorkspace: Workspace | null; onWorkspaceChange: (workspace: Workspace) => void; onDirectoryChange: (workspaces: Workspace[]) => void }) {
  const filesSpace = activeWorkspace;
  const [reload, setReload] = useState(0);
  const [createdProject, setCreatedProject] = useState<Workspace | null>(null);
  const [summaries, setSummaries] = useState<Record<string, ProjectSummary>>({});
  const [detailsLoading, setDetailsLoading] = useState(true);
  const [detailsError, setDetailsError] = useState("");
  const [detailsReload, setDetailsReload] = useState(0);
  const mounted = useRef(false);
  const creating = useRef<AbortController | null>(null);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; creating.current?.abort(); };
  }, []);
  const [selected, setSelected] = useState<Workspace | null>(null);
  const [items, setItems] = useState<Workspace[] | null>(null);
  const [loadError, setLoadError] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    fetch("/api/workspaces", { signal: controller.signal, cache: "no-store" })
      .then(async (response) => {
        const body = await response.json().catch(() => null);
        if (controller.signal.aborted) return;
        if (response.ok && Array.isArray(body?.workspaces)) {
          setItems(body.workspaces);
          onDirectoryChange(body.workspaces);
          try {
            const remembered = sessionStorage.getItem("aidrive:last-workspace");
            const workspace = body.workspaces.find((item: Workspace) => item.id === remembered);
            if (workspace) onWorkspaceChange(workspace);
          } catch {}
        }
        else setLoadError(true);
      })
      .catch((err) => {
        if (err?.name !== "AbortError") setLoadError(true);
      });
    return () => controller.abort();
  }, [onWorkspaceChange, onDirectoryChange, reload]);

  useEffect(() => { if (view === "create-space") nameInput.current?.focus(); }, [view, nameInput]);

  useEffect(() => {
    if (!items || !["spaces", "create-space", "overview"].includes(view)) return;
    if (view === "overview" && filesSpace) return;
    const controller = new AbortController();
    async function load() {
      setDetailsLoading(true);
      try {
        const response = await fetch("/api/workspaces/summaries", { cache: "no-store", signal: controller.signal });
        const body = await response.json().catch(() => null);
        if (!response.ok || !Array.isArray(body?.summaries) || !body.summaries.every(isProjectSummary)) throw Error();
        if (!controller.signal.aborted) {
          setSummaries(Object.fromEntries(body.summaries.map((item: ProjectSummary) => [item.id, item])));
          setDetailsError("");
        }
      } catch {
        if (!controller.signal.aborted) setDetailsError("Project details could not be refreshed. Available projects can still be opened.");
      } finally {
        if (!controller.signal.aborted) setDetailsLoading(false);
      }
    }
    void load();
    return () => controller.abort();
  }, [items, view, filesSpace, detailsReload]);

  // A notification's Review lands on that project's desk.
  useEffect(() => {
    const open = (event: Event) => {
      const workspace = items?.find(item => item.id === (event as CustomEvent<string>).detail);
      if (workspace) onWorkspaceChange(workspace);
    };
    window.addEventListener("aidrive:open-project", open);
    return () => window.removeEventListener("aidrive:open-project", open);
  }, [items, onWorkspaceChange]);

  // The desk asks for a project's AI access (to connect an assistant): show it under Projects.
  useEffect(() => {
    const open = (event: Event) => {
      const workspace = items?.find(item => item.id === (event as CustomEvent<string>).detail);
      if (!workspace) return;
      setSelected(workspace);
      window.location.hash = "spaces";
      setTimeout(() => { const panel = document.getElementById("project-access"); panel?.scrollIntoView({ block: "start" }); panel?.querySelector<HTMLElement>("input, button, a")?.focus(); }, 60);
    };
    window.addEventListener("aidrive:open-access", open);
    return () => window.removeEventListener("aidrive:open-access", open);
  }, [items]);

  function openProject(workspace: Workspace) {
    if (filesSpace?.id !== workspace.id && !confirmFileNavigation()) return;
    onWorkspaceChange(workspace);
    try { sessionStorage.setItem("aidrive:last-workspace", workspace.id); } catch {}
    window.location.hash = "panel-overview";
    requestAnimationFrame(() => document.getElementById("main-content")?.focus());
  }

  async function create() {
    const controller = new AbortController();
    creating.current = controller;
    setBusy(true);
    setError(null);
    try {
      const response = await fetch("/api/workspaces", {
        method: "POST",
        signal: controller.signal,
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ name }),
      });
      const body = await response.json().catch(() => null);
      if (!mounted.current || controller.signal.aborted) return;
      if (response.status === 201 && body?.workspace) {
        setItems((current) => [...(current ?? []), body.workspace]);
        onDirectoryChange([...(items ?? []), body.workspace]);
        setCreatedProject(body.workspace);
        setName("");
      } else {
        setError(workspaceErrors[body?.error] ?? "Something went wrong. Nothing was saved.");
      }
    } catch {
      if (mounted.current && !controller.signal.aborted) setError("Creation was not confirmed. Refresh projects before trying again.");
    } finally {
      if (creating.current === controller) creating.current = null;
      if (mounted.current) setBusy(false);
    }
  }

  return (
    <section className={styles.workspaces} data-open={!!filesSpace} data-view={view} id="spaces" aria-labelledby="spaces-title">
      <div className={styles.directory} hidden={!!filesSpace && !["spaces", "create-space"].includes(view)}>
        <ProjectGallery projects={items} summaries={summaries} detailsLoading={detailsLoading} detailsError={detailsError} onRetryDetails={() => setDetailsReload(value => value + 1)} activeId={filesSpace?.id} accessId={selected?.id} error={loadError}
          onRetry={() => { setLoadError(false); setItems(null); setReload(value => value + 1); }}
          onSelect={openProject}
          onAccess={workspace => { setSelected(selected?.id === workspace.id ? null : workspace); requestAnimationFrame(() => document.getElementById("project-access")?.scrollIntoView({ block: "start" })); }} />
        <form className={styles.createSpace} id="create-space" onSubmit={event => { event.preventDefault(); void create(); }}>
          <label htmlFor="space-name">New project<span>A separate workspace for its assistants and files.</span></label>
          <input id="space-name" ref={nameInput} required maxLength={120} placeholder="Project name" value={name} onChange={event => setName(event.target.value)} />
          <button className="primary-button" type="submit" disabled={busy}><Icon name="plus"/>{busy ? "Creating…" : "Create project"}</button>
          {error && <p className="auth-error" role="alert">{error}</p>}
        </form>
        {createdProject && <p className={styles.createdNotice} role="status">Project “{createdProject.name}” created.<button type="button" onClick={() => openProject(createdProject)}>Open project<Icon name="arrow"/></button></p>}
        {selected && <div id="project-access" className={styles.accessPanel}><AgentAccess key={selected.id} workspace={selected} /></div>}
      </div>
      {filesSpace && <div className={styles.workspaceBody}>
        <div className={styles.workspaceContext} hidden={["overview", "assistants", "spaces", "create-space", "account"].includes(view)}><a href="#spaces" onClick={() => requestAnimationFrame(() => document.getElementById("main-content")?.focus())}><ProjectMark project={filesSpace}/><span><strong title={filesSpace.name}>{filesSpace.name}</strong><small>PROJECT / {filesSpace.id.slice(0,8)}</small></span><CaretUpDown size={16} aria-hidden="true"/></a><span className={styles.contextRole}>{filesSpace.role === "owner" ? "Owner" : filesSpace.role === "editor" ? "Can edit" : "Read only"}</span></div>

        <div hidden={view !== "overview"} id="panel-overview"><PresenceStrip key={`p-${filesSpace.id}`} workspace={filesSpace} /><RelayDesk key={filesSpace.id} workspace={filesSpace} /><div id="panel-handoffs"><HandoffsPanel key={`h-${filesSpace.id}`} workspace={filesSpace} /></div></div>
        <div hidden={view !== "assistants"} id="panel-assistants"><WorkspaceConsole workspace={filesSpace} projects={items ?? [filesSpace]} onProjectChange={openProject} currentEmail={currentEmail} /><AgentAccess key={`aa-${filesSpace.id}`} workspace={filesSpace} /></div>
        <div hidden={view !== "map"}><MapPanel key={`map-${filesSpace.id}`} workspace={filesSpace} /></div>
        <div hidden={view !== "messages"} id="panel-messages"><MessagesPanel key={`m-${filesSpace.id}`} workspace={filesSpace} active={view === "messages"} /></div>
        <div hidden={view !== "review"} id="panel-review"><ReviewPanel key={`r-${filesSpace.id}`} workspace={filesSpace} /></div>
        <div hidden={view !== "knowledge"} id="panel-knowledge"><KnowledgePanel key={`k-${filesSpace.id}`} workspace={filesSpace} /></div>
        <div hidden={view !== "files"} id="panel-files"><FilesPanel key={filesSpace.id} workspace={filesSpace} active={view === "files"} /></div>
        <div hidden={view !== "activity"} id="panel-activity"><ActivityPanel key={`a-${filesSpace.id}`} workspace={filesSpace} /></div>
        <div hidden={view !== "sessions"} id="panel-sessions"><SessionsPanel key={`s-${filesSpace.id}`} workspace={filesSpace} /></div>
      </div>}
    </section>
  );
}

export default function Home() {
  const [apiStatus, setApiStatus] = useState<ApiStatus>("checking");
  const [auth, setAuth] = useState<AuthState>({ phase: "loading" });
  const [signup, setSignup] = useState(false);
  const spaceNameInput = useRef<HTMLInputElement>(null);
  const [view, setView] = useState("overview");
  const [activeWorkspace, setActiveWorkspace] = useState<Workspace | null>(null);
  const [availableWorkspaces, setAvailableWorkspaces] = useState<Workspace[]>([]);
  const focusOnView = useRef<{ view: string; id: string } | null>(null);
  useEffect(() => {
    if (focusOnView.current?.view === view) {
      document.getElementById(focusOnView.current.id)?.focus();
      focusOnView.current = null;
    }
  }, [view]);
  useEffect(() => {
    const navigate = () => {
      const hash = window.location.hash.slice(1).replace(/^panel-/, "");
      if (hash === "main-content") return;
      // The desktop app's notifications open a project's desk: #overview?project=<id>.
      const [name, query] = hash.split("?");
      const project = new URLSearchParams(query ?? "").get("project");
      if (project && /^[0-9a-f-]{36}$/i.test(project)) {
        try { sessionStorage.setItem("aidrive:last-workspace", project); } catch {}
        window.dispatchEvent(new CustomEvent("aidrive:open-project", { detail: project }));
        history.replaceState(null, "", `#${name}`);
      }
      setView(viewFromHash(name));
    };
    navigate();
    window.addEventListener("hashchange", navigate);
    return () => window.removeEventListener("hashchange", navigate);
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    const options = { signal: controller.signal, cache: "no-store" as const };
    (async () => {
      const response = await fetch("/api/auth/session", options);
      const body = await response.json().catch(() => null);
      const mode = await fetch("/api/local/mode", options).then((r) => r.json()).catch(() => null);
      const local = mode?.local === true;
      // An older API without /auth/config, or any error, leaves account creation hidden.
      const config = await fetch("/api/auth/config", options).then((r) => r.ok ? r.json() : null).catch(() => null);
      setSignup(config?.signup === true);
      if (response.ok && body?.user) return setAuth({ phase: "signed-in", user: body.user, local });
      if (response.status !== 401) return setAuth({ phase: "unavailable" });
      if (!local) return setAuth({ phase: "signed-out" });
      // Local install: a page request alone cannot prove it comes from you
      // rather than another program, so this browser asks for a code that a
      // window already signed in to AIDrive approves.
      setAuth({ phase: "local-signin", expired: new URLSearchParams(window.location.search).get("signin") === "expired" });
    })().catch((error) => {
      if (error?.name !== "AbortError") setAuth({ phase: "unavailable" });
    });
    return () => controller.abort();
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    fetch("/api/readyz", { signal: controller.signal, cache: "no-store" })
      .then(async (response) => {
        if (response.ok) return setApiStatus("ready");
        // A 503 body from our API means the process is up but a dependency is not;
        // anything else (proxy error, no body) means the API itself is unreachable.
        const body = await response.json().catch(() => null);
        setApiStatus(body?.service === "aidrive-api" ? "degraded" : "offline");
      })
      .catch((error) => {
        if (error?.name !== "AbortError") setApiStatus("offline");
      });
    return () => controller.abort();
  }, []);

  return (
    <main className={styles.shell} data-active={!!activeWorkspace} data-signed-in={auth.phase === "signed-in"} data-view={view} id="home">
      <a className={styles.skipLink} href="#main-content" onClick={event => { event.preventDefault(); document.getElementById("main-content")?.focus(); }}>Skip to content</a>
      <header className={styles.appBar}>
        <a className={styles.brand} href="#panel-overview" aria-label="AIDrive home"><span className={styles.brandMark}><svg width="26" height="26" viewBox="0 0 24 24" aria-hidden="true"><rect x="2.5" y="6.5" width="12" height="15" rx="3" transform="rotate(-12 8.5 14)" fill="none" stroke="currentColor" strokeWidth="1.8" opacity=".55"/><rect x="8.5" y="2.5" width="12.5" height="15.5" rx="3.2" fill="currentColor"/><path d="M12 9.5h6M12 13h4" stroke="#0c2219" strokeWidth="1.8" strokeLinecap="round"/></svg></span>AIDrive</a>
        {auth.phase === "signed-in" && <>
        <nav className={styles.navigation} aria-label="Main navigation">
          {PRIMARY.map(([label, id, icon]) => <a key={id} data-secondary={id === "account" || undefined} href={id === "spaces" || id === "account" ? `#${id}` : `#panel-${id}`} aria-current={view === id ? "page" : undefined}><Icon name={icon}/><span>{label}</span></a>)}
          <details className={styles.moreNavigation} data-current={moreViews().includes(view) || undefined} onClick={event => { if (!(event.target as HTMLElement).closest("a")) return; event.currentTarget.removeAttribute("open"); setTimeout(() => document.getElementById("main-content")?.focus({ preventScroll: true }), 0); }} onKeyDown={event => { if (event.key === "Escape" && event.currentTarget.open) { event.currentTarget.removeAttribute("open"); event.currentTarget.querySelector("summary")?.focus(); } }}><summary><Icon name="spaces"/><span>More</span></summary><div className={styles.moreMenu}>{[["Settings", "account", "settings"]].map(([label, id, icon]) => <a key={id} data-mobile-only href="#account" aria-current={view === id ? "page" : undefined}><Icon name={icon}/>{label}</a>)}{MORE.map(([label,id,icon]) => <a key={id} href={`#panel-${id}`} aria-current={view === id ? "page" : undefined}><Icon name={icon}/>{label}</a>)}</div></details>
        </nav>
        <div className={styles.sidebarBottom}>
          <details className={styles.projectSwitcher}>
            <summary className={styles.projectLink}>{activeWorkspace ? <ProjectMark project={activeWorkspace} size="small"/> : <Icon name="drive"/>}<span><strong title={activeWorkspace?.name}>{activeWorkspace?.name || "Choose a project"}</strong><small>Switch project</small></span><CaretUpDown size={15} aria-hidden="true"/></summary>
            <div className={styles.switcherMenu}>
              <p>Your projects</p>
              {availableWorkspaces.map(workspace => <button key={workspace.id} type="button" aria-label={`Switch to project ${workspace.name} · ${workspace.id.slice(0, 8)}`} aria-pressed={activeWorkspace?.id === workspace.id} onClick={event => {
                if (activeWorkspace?.id !== workspace.id && !confirmFileNavigation()) return;
                setActiveWorkspace(workspace);
                try { sessionStorage.setItem("aidrive:last-workspace", workspace.id); } catch {}
                window.location.hash = "panel-overview";
                const disclosure = event.currentTarget.closest("details");
                disclosure?.removeAttribute("open");
                disclosure?.querySelector("summary")?.focus();
              }}><ProjectMark project={workspace} /><span><strong>{workspace.name}</strong><small>{workspace.id.slice(0,8)}</small></span>{activeWorkspace?.id === workspace.id && <Check size={16} aria-hidden="true"/>}</button>)}
              <a href="#spaces" onClick={event => { event.currentTarget.closest("details")?.removeAttribute("open"); if (view === "spaces") document.getElementById("spaces-title")?.focus(); else focusOnView.current = { view: "spaces", id: "spaces-title" }; }}>Browse all projects<Icon name="arrow"/></a>
              <a href="#create-space" onClick={event => { event.currentTarget.closest("details")?.removeAttribute("open"); if (view === "create-space") spaceNameInput.current?.focus(); else focusOnView.current = { view: "create-space", id: "space-name" }; }}>New project<Icon name="plus"/></a>
            </div>
          </details>
        </div>
        </>}
      </header>
      <section className={styles.mainArea} aria-label="Mission control">
        <header className={styles.topbar}>
          <div className={styles.breadcrumbs}><span>Workspace console</span><span>/</span><strong>Mission control</strong></div>
          <div className={styles.apiStatus} data-status={apiStatus} role="status"><span/>{apiLabels[apiStatus]}</div>
        </header>
        <div className={styles.content} id="main-content" tabIndex={-1}>
          {auth.phase === "signed-in" && auth.local && <SigninApprovals />}
          <header className={styles.intro}>
            <div><p className={styles.eyebrow}><span/> AIDRIVE MISSION CONTROL</p><h1>Your project.<br/><span>Every assistant, in view.</span></h1><p className={styles.subtitle}>Your spaces, connected assistants and project context.</p></div>
            <div className={styles.introAction}>{auth.phase === "signed-in" ? <button className="primary-button" type="button" onClick={() => spaceNameInput.current?.focus()}><Icon name="plus"/>New space</button> : <a className={styles.signInLink} href="#account">Open your account <Icon name="arrow"/></a>}</div>
            <div className={styles.introLines} aria-hidden="true"><span/><span/><span/></div>
          </header>
          <div id="account" className={styles.account} hidden={auth.phase === "signed-in" && view !== "account"}><AuthPanel auth={auth} signup={signup} onChange={next => { setAuth(next); if (next.phase !== "signed-in") { setActiveWorkspace(null); setAvailableWorkspaces([]); } }} /></div>
          {auth.phase === "signed-in" && <WorkspacesPanel key={auth.user.id} nameInput={spaceNameInput} currentEmail={auth.user.email} view={view} activeWorkspace={activeWorkspace} onDirectoryChange={setAvailableWorkspaces} onWorkspaceChange={setActiveWorkspace} />}
          <footer className={styles.footer}><span>AIDrive</span><span>Your work. Your context. Your control.</span></footer>
        </div>
      </section>
    </main>
  );
}
