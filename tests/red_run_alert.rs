//! A red live or scheduled run files an issue (#190).
//!
//! The live tier is deliberately non-blocking, and the weekly devlaunch
//! contract re-solve is the only leg that can discover a new devlaunch
//! release — so both depend entirely on somebody *noticing* a red run. The
//! alert workflow is what does the noticing: it reconciles one tracking issue
//! per watched workflow, filing on red, updating rather than duplicating, and
//! closing on the next green of the same class.
//!
//! Offline by design, like its neighbours: half the seam is the workflow text
//! itself (what it subscribes to, what it may write, which runs it reacts to),
//! and the other half is the reconciliation script, driven here against a
//! recording `gh` stub — the same shim ethos `tests/live_devlaunch.rs` applies
//! to `devpod` — so the create-vs-comment-vs-close decisions are asserted at
//! the boundary they cross, with no network and no real tracker involved.

use std::fs;
use std::path::PathBuf;

/// A file in this repository, read by its path relative to the crate root.
fn repo_file(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel);
    fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} ships in this repo: {e}", path.display()))
}

/// A workflow with its full-line comments removed, as in
/// `tests/devcontainer_prebuild.rs` and for the same reason: this repo's
/// workflows discuss their own triggers at length, so a substring check
/// against the raw text would be reading the commentary.
fn workflow(rel: &str) -> String {
    repo_file(rel)
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A top-level block of a workflow file — `on:`, `permissions:`, `jobs:` —
/// from its key to the next line that starts in column zero.
fn top_level_block(workflow: &str, key: &str) -> String {
    let start = workflow.find(&format!("\n{key}:")).map_or_else(
        || {
            assert!(
                workflow.starts_with(&format!("{key}:")),
                "the workflow declares `{key}:`"
            );
            0
        },
        |index| index + 1,
    );
    let rest = &workflow[start..];
    let mut block = String::new();
    for (number, line) in rest.lines().enumerate() {
        let starts_new_block =
            number > 0 && !line.starts_with([' ', '\t']) && !line.trim().is_empty();
        if starts_new_block {
            break;
        }
        block.push_str(line);
        block.push('\n');
    }
    block
}

/// One key of the reconciling job — `if:`, `concurrency:` — with every line
/// nested under it, joined on single spaces so that how the YAML is wrapped is
/// not part of what a test compares.
fn job_key(key: &str) -> String {
    let jobs = top_level_block(&workflow(ALERT), "jobs");
    let mut lines = jobs
        .lines()
        .skip_while(|line| !line.starts_with(&format!("    {key}:")));
    let first = lines
        .next()
        .unwrap_or_else(|| panic!("the reconciling job declares `{key}:`"));
    std::iter::once(first)
        .chain(lines.take_while(|line| line.starts_with("     ") || line.is_empty()))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `name:` a workflow declares — the string `workflow_run` subscribes by.
fn declared_name(rel: &str) -> String {
    workflow(rel)
        .lines()
        .find_map(|line| line.strip_prefix("name:"))
        .unwrap_or_else(|| panic!("{rel} declares a `name:`"))
        .trim()
        .trim_matches('"')
        .to_string()
}

const ALERT: &str = ".github/workflows/red-run-alert.yml";

/// `workflow_run` subscribes by *display name*, not by file name — so the
/// subscription is a string that nothing at GitHub's end validates, and a
/// rename of either watched workflow would disconnect the alert without a
/// word. This derives the expected names from the watched files' own `name:`
/// fields, so a rename either moves both ends or fails here.
#[test]
fn the_alert_watches_both_nonblocking_legs_by_their_declared_names() {
    let triggers = top_level_block(&workflow(ALERT), "on");
    assert!(
        triggers.contains("workflow_run:"),
        "the alert is triggered by the watched runs completing, not by a \
         schedule of its own:\n{triggers}"
    );
    assert!(
        triggers.contains("completed"),
        "`completed` is the only type that carries a conclusion — `requested` \
         fires before there is anything to reconcile:\n{triggers}"
    );
    for watched in [
        ".github/workflows/live.yml",
        ".github/workflows/devlaunch-contract.yml",
    ] {
        let name = declared_name(watched);
        assert!(
            triggers.contains(&format!("\"{name}\"")),
            "the alert subscribes to {watched} by its declared name \
             `{name}`:\n{triggers}"
        );
    }
}

/// The narrow-job pattern the repo's other workflows already follow: the
/// workflow as a whole can only read, and the ability to write issues is
/// granted to the one job that reconciles the tracking issue. The distinction
/// is what a step added later in some unrelated job could do — file and close
/// issues on this repo, or not.
#[test]
fn only_the_reconciling_job_may_write_issues() {
    let alert = workflow(ALERT);
    let workflow_level = top_level_block(&alert, "permissions");
    assert!(
        workflow_level.contains("contents: read"),
        "the default for the whole workflow is read-only:\n{workflow_level}"
    );
    assert!(
        !workflow_level.contains("issues:"),
        "issue write is never a workflow-wide grant — every job added later \
         would inherit it silently:\n{workflow_level}"
    );
    assert_eq!(
        top_level_block(&alert, "jobs")
            .matches("issues: write")
            .count(),
        1,
        "exactly one job may write issues: the one that reconciles the \
         tracking issue"
    );
}

/// The guard, whole. Its three comparisons are each necessary and none is
/// sufficient, so what matters is how they are assembled — and asserting them
/// one substring at a time cannot see that. Turning the first `&&` into `||`
/// lets a fork's run through to the job that holds `issues: write`; turning the
/// `||` into `&&` asks for a run with two names, so the alert never fires
/// again. Both leave every substring in place.
///
/// What the expression *means* is
/// `the_alert_reacts_only_to_the_runs_nothing_else_stands_behind` below.
#[test]
fn the_guard_is_exactly_this_expression() {
    assert_eq!(
        job_key("if"),
        "if: >- github.event.workflow_run.head_repository.full_name == github.repository \
         && ((github.event.workflow_run.name == 'live' \
         && github.event.workflow_run.head_branch == 'main') \
         || (github.event.workflow_run.name == 'devlaunch contract' \
         && github.event.workflow_run.event == 'schedule'))"
    );
}

/// Whether the job's own `if:` admits a run. The expression uses only `==`,
/// `&&`, `||`, parentheses and single-quoted strings, which bash's `[[ ]]`
/// reads the same way GitHub does, so once the fields are variables the
/// shipped text can be evaluated instead of paraphrased.
fn admits(head_repo: &str, name: &str, branch: &str, event: &str) -> bool {
    let mut guard = job_key("if")
        .strip_prefix("if: >- ")
        .expect("the guard is a folded scalar")
        .to_string();
    for (field, variable) in [
        (
            "github.event.workflow_run.head_repository.full_name",
            "$HEAD_REPO",
        ),
        ("github.event.workflow_run.head_branch", "$BRANCH"),
        ("github.event.workflow_run.event", "$EVENT"),
        ("github.event.workflow_run.name", "$NAME"),
        ("github.repository", "\"$REPO\""),
    ] {
        guard = guard.replace(field, variable);
    }
    assert!(
        !guard.contains("github."),
        "every field the guard reads is given a value here: {guard}"
    );
    let status = std::process::Command::new("bash")
        .args(["-c", &format!("[[ {guard} ]]")])
        .env("REPO", "blooop/wayfinder")
        .env("HEAD_REPO", head_repo)
        .env("NAME", name)
        .env("BRANCH", branch)
        .env("EVENT", event)
        .status()
        .expect("bash evaluates the guard");
    match status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!("the guard is not an expression bash can read ({other:?}): {guard}"),
    }
}

/// The subscription is wider than the promise, so the guard narrows it to the
/// runs nothing else stands behind: live runs on `main`, and the contract
/// workflow's weekly re-solve. A red pull-request run already blocks its pull
/// request.
///
/// A contract run dispatched by hand does not count in either direction, even
/// on `main`. Only the scheduled run re-solves devlaunch; a dispatched one
/// tests the committed lock. Its green therefore says nothing about the
/// release that turned the schedule red, and closing on it would withdraw a
/// summons that is still true.
///
/// A fork chooses every field but one. Its default branch is `main`, so a
/// `pull_request:` leg added to its copy of `live.yml` yields a run named
/// `live`, on `main`, with a conclusion its own code decides — and a forged
/// `success` would close a real summons. Which repository the run belongs to
/// is the field it cannot forge.
#[test]
fn the_alert_reacts_only_to_the_runs_nothing_else_stands_behind() {
    const OURS: &str = "blooop/wayfinder";
    const FORK: &str = "someone/wayfinder";
    const CONTRACT: &str = "devlaunch contract";
    for (repo, name, branch, event, counts) in [
        (OURS, "live", "main", "push", true),
        (OURS, "live", "main", "workflow_dispatch", true),
        (OURS, "live", "topic", "workflow_dispatch", false),
        (OURS, CONTRACT, "main", "schedule", true),
        (OURS, CONTRACT, "main", "workflow_dispatch", false),
        (OURS, CONTRACT, "main", "push", false),
        (OURS, CONTRACT, "topic", "pull_request", false),
        (FORK, "live", "main", "pull_request", false),
        (FORK, CONTRACT, "main", "pull_request", false),
        (FORK, CONTRACT, "main", "schedule", false),
        // A deleted fork leaves the field null, which compares as empty.
        ("", "live", "main", "pull_request", false),
    ] {
        assert_eq!(
            admits(repo, name, branch, event),
            counts,
            "`{name}` on `{branch}` of `{repo}`, triggered by `{event}`"
        );
    }
}

/// `workflow_run` runs with a write token whatever triggered the watched run,
/// so nothing that run controls may be executed. Two ways in: checking out its
/// commit rather than the default branch's, and an expression pasted into a
/// `run:` line, where a branch name is shell source. The checkout therefore
/// takes no arguments, and the only thing run is the script, by path.
#[test]
fn nothing_from_the_watched_run_is_checked_out_or_pasted_into_a_shell() {
    let steps = job_key("steps");
    assert!(
        steps.starts_with("steps: - uses: actions/checkout@v7 - name: "),
        "the checkout is the default one, with no `ref:` or `repository:`: {steps}"
    );
    assert_eq!(
        steps.matches("uses: ").count(),
        1,
        "no other action runs beside the write token: {steps}"
    );
    assert!(
        steps.ends_with(&format!(" run: {SCRIPT}")) && steps.matches("run: ").count() == 1,
        "the job runs the script by path and nothing else: {steps}"
    );
}

/// The reconciliation script, run for real against a recording `gh`.
///
/// The stub answers `gh issue list` with whatever the caller says the tracker
/// holds (the text a real `gh --jq` would print: matching issue numbers, one
/// per line, or nothing) and records every call's full argv — so each test
/// states a tracker state and a run conclusion, and asserts the writes that
/// crossed the boundary. Everything the script needs arrives in its
/// environment, exactly as the workflow hands it.
fn reconcile(test: &str, workflow_name: &str, conclusion: &str, open_issues: &str) -> Vec<String> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    fs::create_dir_all(&dir).expect("the test scratch directory is writable");
    let log = dir.join("gh.log");
    let _ = fs::remove_file(&log);

    let stub = dir.join("gh");
    fs::write(
        &stub,
        "#!/usr/bin/env bash\n\
         printf '%s\\n' \"$*\" >> \"$GH_LOG\"\n\
         case \"$1 $2\" in\n\
         \x20 'issue list') printf '%s' \"$GH_OPEN_ISSUES\" ;;\n\
         \x20 'issue create') echo 'https://github.invalid/issues/999' ;;\n\
         esac\n",
    )
    .expect("the gh stub is writable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755))
            .expect("the gh stub can be made executable");
    }

    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(SCRIPT);
    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").expect("a test process has a PATH")
    );
    let output = std::process::Command::new(&script)
        .env("PATH", path)
        .env("GH_LOG", &log)
        .env("GH_OPEN_ISSUES", open_issues)
        .env("WORKFLOW_NAME", workflow_name)
        .env("CONCLUSION", conclusion)
        .env("RUN_URL", "https://github.invalid/actions/runs/1")
        .env("REPO", "blooop/wayfinder")
        .output()
        .unwrap_or_else(|e| panic!("{SCRIPT} ships in this repo and runs: {e}"));
    assert!(
        output.status.success(),
        "the script reconciles without error:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    match fs::read_to_string(&log) {
        Ok(calls) => calls.lines().map(str::to_string).collect(),
        // No log file means the stub was never invoked: zero gh calls.
        Err(_) => Vec::new(),
    }
}

const SCRIPT: &str = ".github/scripts/red_run_alert.sh";

/// A red run of a watched workflow with nothing already open files the
/// tracking issue, titled for the workflow so each watched leg reconciles
/// against its own issue and nobody has to read the body to know which leg is
/// red.
#[test]
fn a_red_run_with_no_open_issue_files_one() {
    let calls = reconcile("red_files", "live", "failure", "");
    let creates: Vec<&String> = calls
        .iter()
        .filter(|call| call.starts_with("issue create"))
        .collect();
    assert_eq!(creates.len(), 1, "one red run, one filed issue: {calls:?}");
    assert!(
        creates[0].contains("Red run: live"),
        "the title names the workflow that went red: {}",
        creates[0]
    );
    assert!(
        creates[0].contains("https://github.invalid/actions/runs/1"),
        "the issue points at the run it summons somebody to: {}",
        creates[0]
    );
    assert!(
        calls
            .iter()
            .any(|call| call.contains("A contract run started by hand does not close it")),
        "the issue says which green closes it, or a by-hand green looks like a \
         broken alert: {calls:?}"
    );
    assert!(
        !calls.iter().any(|call| call.starts_with("issue comment")),
        "nothing existed to update: {calls:?}"
    );
}

/// A leg that stays red across several runs keeps a single summons: the
/// existing issue gains a comment pointing at the newest red run, and no
/// second issue appears. This is the idempotence the ticket asks for — the
/// failure mode it forecloses is a weekly schedule papering the tracker with
/// one issue per red Monday.
#[test]
fn a_red_run_with_an_open_issue_updates_it_instead_of_duplicating() {
    let calls = reconcile("red_updates", "live", "failure", "42\n");
    assert!(
        !calls.iter().any(|call| call.starts_with("issue create")),
        "the open issue is the summons — no duplicate: {calls:?}"
    );
    let comments: Vec<&String> = calls
        .iter()
        .filter(|call| call.starts_with("issue comment 42"))
        .collect();
    assert_eq!(
        comments.len(),
        1,
        "the existing issue is pointed at the newest red run: {calls:?}"
    );
    assert!(
        comments[0].contains("https://github.invalid/actions/runs/1"),
        "the update carries the run it reports: {}",
        comments[0]
    );
}

/// The next green run of the same class closes the summons itself, pointing
/// at the run that cleared it — the other half of idempotence: the issue's
/// open/closed state tracks the leg's red/green state with no human in the
/// loop.
#[test]
fn a_green_run_closes_the_open_summons() {
    let calls = reconcile("green_closes", "live", "success", "42\n");
    let closes: Vec<&String> = calls
        .iter()
        .filter(|call| call.starts_with("issue close 42"))
        .collect();
    assert_eq!(closes.len(), 1, "the summons is withdrawn: {calls:?}");
    assert!(
        closes[0].contains("https://github.invalid/actions/runs/1"),
        "the close names the green run that cleared it: {}",
        closes[0]
    );
    assert!(
        !calls.iter().any(|call| call.starts_with("issue create")),
        "a green run never files anything: {calls:?}"
    );
}

/// A green run with nothing open is the steady state — every merge to `main`
/// lands here — and it writes nothing at all: no issue, no comment, no noise
/// in the tracker for the ordinary case of things working.
#[test]
fn a_green_run_with_nothing_open_writes_nothing() {
    let calls = reconcile("green_quiet", "live", "success", "");
    assert!(
        !calls.iter().any(|call| !call.starts_with("issue list")),
        "the steady state is silent — the only gh call is the lookup: {calls:?}"
    );
}

/// Red is not spelled one way. A red X on the Actions tab is `failure`,
/// `timed_out` *or* `startup_failure`, and both of the latter are reachable on
/// the very legs this alert watches: `live.yml` declares no `timeout-minutes`,
/// so the leg whose whole job is asserting wall-clock budgets overruns into
/// GitHub's own timeout rather than into a test assertion, and a workflow that
/// stops parsing concludes `startup_failure` before there is a step to fail. A
/// summons that answers only to the literal string `failure` leaves exactly
/// those two unnoticed — the failure this whole workflow exists to foreclose,
/// reintroduced one string comparison in.
#[test]
fn every_red_conclusion_summons_somebody() {
    for conclusion in ["failure", "timed_out", "startup_failure"] {
        let calls = reconcile(&format!("red_{conclusion}"), "live", conclusion, "");
        assert_eq!(
            calls
                .iter()
                .filter(|call| call.starts_with("issue create"))
                .count(),
            1,
            "`{conclusion}` renders as a red run and files a summons: {calls:?}"
        );
        let open = reconcile(
            &format!("red_open_{conclusion}"),
            "live",
            conclusion,
            "42\n",
        );
        assert_eq!(
            open.iter()
                .filter(|call| call.starts_with("issue comment 42"))
                .count(),
            1,
            "and it updates the standing summons rather than withdrawing it: \
             {open:?}"
        );
    }
}

/// A cancelled or skipped run is neither red nor green — the trigger's
/// `completed` type delivers both anyway — and neither may move anything:
/// filing on one would summon somebody to a run that was superseded, and
/// closing on one would withdraw a summons on no evidence at all. Both
/// directions are asserted for each, against the tracker state where the wrong
/// write is possible. These two exclusions are also what keeps the test above
/// honest: red is defined as "not green", so a conclusion not named here
/// becomes a summons.
#[test]
fn a_run_with_no_verdict_is_neither_red_nor_green() {
    for conclusion in ["cancelled", "skipped"] {
        let with_summons = reconcile(&format!("{conclusion}_open"), "live", conclusion, "42\n");
        assert!(
            !with_summons
                .iter()
                .any(|call| !call.starts_with("issue list")),
            "an open summons survives a {conclusion} run: {with_summons:?}"
        );
        let without = reconcile(&format!("{conclusion}_quiet"), "live", conclusion, "");
        assert!(
            !without.iter().any(|call| !call.starts_with("issue list")),
            "a {conclusion} run files nothing: {without:?}"
        );
    }
}

/// Each watched workflow reconciles against its own issue: the title embeds
/// the workflow's name, and the lookup matches that title exactly — not as a
/// substring, and not against the other leg's issue. A red contract re-solve
/// while the live summons is open must file a second issue, not comment on
/// the first.
#[test]
fn each_watched_workflow_has_a_summons_of_its_own() {
    let calls = reconcile("own_summons", "devlaunch contract", "failure", "");
    let lookup = calls
        .iter()
        .find(|call| call.starts_with("issue list"))
        .expect("the reconciliation starts from what the tracker holds");
    assert!(
        lookup.contains(
            r#"select(.author.login == "app/github-actions" and .title == "Red run: devlaunch contract")"#
        ),
        "the lookup is an exact-title match for this workflow's own summons, \
         and only for one the alert filed — on a public tracker anybody can \
         open an issue with that title: {lookup}"
    );
    let create = calls
        .iter()
        .find(|call| call.starts_with("issue create"))
        .expect("a red run with no matching summons files one");
    assert!(
        create.contains("Red run: devlaunch contract"),
        "the filed issue is titled for the leg that went red: {create}"
    );
}

/// The reconciliation is a search-then-act on one issue, so two of them
/// running at once is how "one open issue per workflow" becomes two. The
/// behavioural tests drive the script one call at a time and cannot see that
/// race, so the block that forecloses it is asserted here, whole.
///
/// Each part is load-bearing. On the *job*, because at the workflow level every
/// completion takes a place, including the contract's pull-request runs that
/// the guard then skips. Keyed on the watched workflow, because the two legs
/// write to different issues and have no reason to wait for each other.
/// `queue: max`, because the default holds one waiting job and cancels it when
/// another arrives, and the cancelled one may be the red.
#[test]
fn two_completions_cannot_reconcile_at_once_and_none_is_dropped() {
    let alert = workflow(ALERT);
    assert!(
        !alert.lines().any(|line| line.starts_with("concurrency:")),
        "a workflow-level group is entered by runs the guard skips"
    );
    assert_eq!(
        job_key("concurrency"),
        "concurrency: group: red-run-alert-${{ github.event.workflow_run.name }} \
         queue: max cancel-in-progress: false"
    );
}

/// The lookup's flag surface, which the tests above cannot see: the stub
/// answers `issue list` whatever follows, so the flags that decide *which*
/// issues can match are asserted here or nowhere. `--state open` is the one
/// that carries weight, and dropping it to `--state all` is a silent break
/// rather than a loud one — a *closed* summons matches the exact title just as
/// well, so a leg that re-reddens after a green comments on an issue nobody is
/// watching and never files a fresh one. Reopening is a human's call; from
/// this script's side a closed summons is not a summons.
#[test]
fn the_lookup_asks_only_for_a_summons_that_is_still_open() {
    let calls = reconcile("lookup_state", "live", "failure", "");
    let lookup = calls
        .iter()
        .find(|call| call.starts_with("issue list"))
        .expect("the reconciliation starts from what the tracker holds");
    assert!(
        lookup.contains("--state open"),
        "only an open issue can be the standing summons: {lookup}"
    );
    // gh lists newest first and stops at 30 unless told otherwise, so a small
    // bound loses an old summons behind newer issues and files a duplicate.
    assert!(
        lookup.contains("--limit 1000 "),
        "the lookup reaches past any plausible number of open issues: {lookup}"
    );
}

/// The `NAME: value` pairs a job block hands a step. Uppercase-with-underscore
/// names only, which is unambiguous in a workflow file: every key YAML itself
/// owns is lowercase or kebab-case, so anything shouting is an environment
/// variable.
fn handed_env(jobs: &str) -> Vec<(&str, &str)> {
    jobs.lines()
        .filter_map(|line| {
            let (name, value) = line.trim().split_once(':')?;
            (!name.is_empty() && name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
                .then_some((name, value.trim()))
        })
        .collect()
}

/// Which run each variable describes — the half of the env contract that
/// comparing key *names* cannot see, and the half where being wrong is
/// invisible. In a `workflow_run` run the context holds *two* runs: the
/// watched one, under `github.event.workflow_run`, and the alert's own, under
/// the bare `github.*` keys. Every variable here has to name the first. The
/// mistake is one token wide and silent in both directions:
/// `${{ github.workflow }}` in place of the watched run's `name` is always
/// `red-run alert`, so both watched legs reconcile against a single summons
/// titled for the alert itself — which is exactly what
/// `each_watched_workflow_has_a_summons_of_its_own` says is foreclosed, and it
/// stays green because that test drives the script with a name the test picked
/// rather than one the job derived. `html_url` likewise: `url` is the REST
/// endpoint, so the summons would point a human at JSON.
///
/// Asserted as literals, as `tests/devcontainer_prebuild.rs` asserts the
/// published image tag in both of the files that must agree on it.
#[test]
fn every_variable_describes_the_watched_run_and_not_the_alerts_own() {
    let jobs = top_level_block(&workflow(ALERT), "jobs");
    let handed = handed_env(&jobs);
    for (name, expression) in [
        // `github.token`, not a PAT: the job-scoped `issues: write` above is
        // the whole permission story, and a secret would route around it.
        ("GH_TOKEN", "${{ github.token }}"),
        ("WORKFLOW_NAME", "${{ github.event.workflow_run.name }}"),
        ("CONCLUSION", "${{ github.event.workflow_run.conclusion }}"),
        ("RUN_URL", "${{ github.event.workflow_run.html_url }}"),
        // The one that is legitimately about the alert's own run: the tracker
        // written to is this repo, which is also where the alert lives.
        ("REPO", "${{ github.repository }}"),
    ] {
        let handed_value = handed
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value);
        assert_eq!(
            handed_value,
            Some(expression),
            "the job hands {name} the expression that names the watched run"
        );
    }
}

/// The two halves tested above only meet if the job really invokes the script
/// and their environment contract holds in both directions: a variable the
/// script reads but the job never sets is an empty title or a `set -u` abort
/// on the runner, and one the job sets but nothing reads is a claim the
/// script silently stopped honouring. `GH_TOKEN` is the one deliberate
/// asymmetry — the job hands it for `gh` itself to consume, so no line of the
/// script names it.
///
/// This is the *names*, and names alone; which run each one describes is
/// `every_variable_describes_the_watched_run_and_not_the_alerts_own` above,
/// because a set of key names is identical whether the values are right or
/// point at the alert's own run.
#[test]
fn the_job_hands_the_script_exactly_what_it_reads() {
    let jobs = top_level_block(&workflow(ALERT), "jobs");
    assert!(
        jobs.contains(SCRIPT),
        "the reconciling job runs the script the tests above drove:\n{jobs}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(SCRIPT))
            .expect("the script ships in this repo")
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "the runner invokes the script directly, so the executable bit \
             has to survive the checkout: mode {mode:o}"
        );
    }

    let mut handed: Vec<&str> = handed_env(&jobs)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| *name != "GH_TOKEN")
        .collect();
    handed.sort_unstable();
    // Deduped like `read` below. A job with two steps could legitimately hand
    // the same variable twice, and without this the comparison fails on the
    // repeat rather than on anything either side got wrong.
    handed.dedup();

    let script = repo_file(SCRIPT);
    let mut read: Vec<&str> = script
        .match_indices("${")
        .filter_map(|(index, _)| {
            let rest = &script[index + 2..];
            let name = &rest[..rest.find('}')?];
            (!name.is_empty() && name.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
                .then_some(name)
        })
        .collect();
    read.sort_unstable();
    read.dedup();

    assert_eq!(
        handed, read,
        "what the job hands (left) is exactly what the script reads (right), \
         GH_TOKEN aside"
    );
}
