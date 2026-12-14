import styles from "./first-run.module.css";

// What a new owner sees before any project exists: the same desk the
// workspace uses, empty, and the one action that starts it.
export default function FirstRun() {
  return <section className={styles.welcome} aria-labelledby="first-run-title">
    <div className={styles.copy}>
      <p className={styles.label}>Welcome to AIDrive</p>
      <h2 id="first-run-title" className={styles.headline}>Every handoff <em>crosses your desk.</em></h2>
      <p className={styles.lead}>Claude Code and Codex share one project with you: <b>files that keep every version</b>, <b>handoffs</b> that carry finished work from one assistant to the next, and <b>memory</b> of what you decided. Each handoff waits for your OK.</p>
      <a className={styles.primary} href="#create-space">Create your first project</a>
      <ol className={styles.steps}>
        <li><span>1</span>Name a project for the folder you code in</li>
        <li><span>2</span>Connect Claude Code or Codex from the project’s AI access</li>
        <li><span>3</span>Your first handoff lands on your desk</li>
      </ol>
    </div>
    <div className={styles.lanes} aria-hidden="true">
      <div className={styles.lane}><b>Codex</b><small>Not connected</small></div>
      <div className={styles.lane} data-you><b>Your desk</b><small>Empty for now</small><div className={styles.slot}><strong>Your first handoff lands here</strong><span>You look, then decide.</span></div></div>
      <div className={styles.lane}><b>Claude Code</b><small>Not connected</small></div>
    </div>
  </section>;
}
