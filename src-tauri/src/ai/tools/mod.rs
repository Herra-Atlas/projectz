//! Tools the model may call during a run.
//!
//! One file per tool holds that tool's schema, executor and tests; nothing else
//! needs to know how it works. [`ToolRegistry`] is the only thing the chat
//! runtime talks to.
//!
//! Executors live in Rust rather than the frontend on purpose. Filesystem and
//! process work is where the latency and the risk are, and a Tauri command
//! round trip per tool call would add latency to every step of an agent loop
//! while putting the permission boundary somewhere it could be bypassed.

mod access;
pub mod agent;
mod approval;
mod ask;
mod background;
mod cache;
mod diff;
mod export;
mod fetch;
mod file;
mod glob;
mod grep;
pub mod host;
mod output;
pub(crate) mod patch;
mod paths;
mod policy;
pub(crate) mod process;
mod registry;
mod run;
mod schedule;
pub mod skills;
mod subagent_wait;
mod terminal;
mod todo;
mod vision;
pub(crate) mod walk;
mod websearch;
pub(crate) mod write;

pub use access::AccessSet;
pub use approval::{Approval, ApprovalGate, ApprovalRequest, QuestionRequest};
pub use cache::ToolCache;
pub use policy::{Decision, PermissionMode};
pub use output::{set_limits, ToolLimits};
pub use registry::{blocking, DynamicTool, Effect, Sink, ToolContext, ToolRegistry, ToolSpec};
pub use run::{RunHandle, SubAgentNotice};
pub use ui::ToolSummary;

/// The path boundary, for the file tree in `panel/`.
///
/// Re-exported at crate visibility rather than the `file` module itself being
/// made public. The panel is app chrome and shares this check so the folder the
/// *user* browses cannot escape the workspace any more than a tool call can --
/// two containment checks would be two things to keep correct, and the one that
/// drifted would be the bug. Nothing else about `file` is needed outside its own
/// module, and this binary is not a library, so crate visibility is enough.
pub(crate) use file::{require_workspace, resolve_within};

/// The folder every tool path resolves against.
///
/// Public because three things outside `tools/` need it and all of them need the
/// *same* value: the runtime writes it when the user picks a workspace, the
/// command layer reports it for the header, and the chat loop puts it in the
/// prompt. Keeping those behind a private module would mean each of them
/// reaching through a tool to get it, which is how a global and a setting end up
/// disagreeing about which folder is current.
pub mod workspace;

/// How one call reads in the transcript.
///
/// Public because the chat loop builds the panel's events from it: the loop
/// knows the arguments and the result, and it is the only place both exist at
/// once. A tool author does not call this — the description is derived, not
/// declared.
pub mod ui;

/// Which set of tools a run may use.
///
/// Sent on the request rather than resolved in the frontend, so a mode that
/// claims to have no tools genuinely sends no `tools` array.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolMode {
    /// No tools at all. The default, and what every non-agent conversation uses.
    #[default]
    Chat,
    /// Workspace read and write access.
    Agent,
}

/// Builds the registry for one run.
///
/// Three independent switches rather than an enum per combination: Agent mode is a
/// mode the user picks, web search is the Agent run's own reach for the network,
/// and sub-agent spawning is withheld for a spawned agent. A user may want any of
/// them without the others.
///
/// The result is sorted by name inside `ToolRegistry`, so the order tools are
/// added here cannot affect the cached request prefix.
///
/// Test-only since the chat loop calls [`registry_for_with`] directly: it always
/// has an `allow_subagents` value to pass, so the wrapper's default of `true`
/// would only ever hide which one a caller meant.
#[cfg(test)]
pub fn registry_for(mode: ToolMode, web_search_enabled: bool) -> ToolRegistry {
    registry_for_with(mode, web_search_enabled, true)
}

/// The same set, with sub-agent spawning optionally withheld.
///
/// A sub-agent is built with `allow_subagents = false`, which is what keeps
/// delegation one level deep: a spawned agent has every workspace tool its parent
/// has *except* the one that would let it spawn again. One flag rather than a
/// depth counter because a depth of more than one was never wanted, and a counter
/// invites a limit that is only ever discovered by exceeding it.
pub fn registry_for_with(
    mode: ToolMode,
    web_search_enabled: bool,
    allow_subagents: bool,
) -> ToolRegistry {
    let mut registry = ToolRegistry::for_mode(mode);
    // Agent-only: delegation is a tool the model reaches for, so it has no place
    // in a Chat conversation that has no tools at all.
    if allow_subagents && mode == ToolMode::Agent {
        registry.add(agent::SUB_AGENT);
        // Added with the spawn tool rather than on its own: waiting is only
        // meaningful for an agent this run was allowed to start, and a run handed
        // one without the other would be offered a door to nothing. Both are
        // withheld from a sub-agent's own registry, which is what keeps delegation
        // one level deep -- including waiting on a sibling it cannot see.
        registry.add(subagent_wait::SUBAGENT_WAIT);
    }
    // Agent-only for the same reason, and one capability narrower: scheduling is only
    // reachable by a run whose access set carries `jobs`, so a job's own run never sees
    // this tool and scheduled work cannot schedule more of itself.
    if mode == ToolMode::Agent {
        registry.add(schedule::SCHEDULE_JOB);
    }
    // Agent-only, whatever the flag says. A Chat conversation is a conversation:
    // it has no tools, and reaching the network on the user's behalf is not the
    // exception that proves otherwise. The flag still narrows an Agent run -- a
    // job may hold `web: false` -- but it can never widen a Chat one.
    if mode == ToolMode::Agent && web_search_enabled {
        registry.add(websearch::spec());
        // Fetching a specific URL only makes sense once searching is on: a model
        // reaches for `web_fetch` after `search_web` has given it a link, and
        // advertising it on its own invites a model to guess URLs.
        registry.add(fetch::spec());
    }
    // The MCP servers the user has switched on, in Agent mode only for the same
    // reason the web tools are: a Chat conversation has no business reaching a
    // program on the machine. The list is a snapshot taken at the last connect or
    // refresh, so building a request never waits on a server -- see
    // [`crate::mcp::manager`].
    if mode == ToolMode::Agent {
        for tool in crate::mcp::manager::snapshot().iter() {
            registry.add_dynamic(tool.clone());
        }
    }
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tool names as owned strings, matching what `names()` returns.
    fn listed(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// Whether a name is in a tool list.
    ///
    /// A helper rather than `Vec::contains`, because a name is a `String` now
    /// that the list spans compile-time and runtime tools, and
    /// `contains(&"read_file")` does not typecheck against one.
    fn has(names: &[String], tool: &str) -> bool {
        names.iter().any(|name| name == tool)
    }

    #[test]
    fn chat_mode_advertises_nothing_whatever_the_flag_says() {
        // The common case must send no `tools` key at all. An empty array is not
        // equivalent: some providers reject the request outright. The flag cannot
        // undo it either -- a Chat run has no network reach to be handed by a
        // request field, which is the whole point of deriving it from the mode
        // rather than trusting whoever built the request.
        assert!(registry_for(ToolMode::Chat, false).specs().is_none());
        assert!(registry_for(ToolMode::Chat, true).specs().is_none());
    }

    #[test]
    fn web_search_is_the_agent_runs_and_the_flag_narrows_it() {
        let names = |mode: ToolMode, search: bool| registry_for(mode, search).names();
        // Off, so the workspace tools are there and neither web tool is.
        let off = names(ToolMode::Agent, false);
        assert!(!has(&off, "search_web"), "{off:?}");
        assert!(!has(&off, "web_fetch"), "{off:?}");
        // On, and both arrive together -- see the fetch test below for why.
        let on = names(ToolMode::Agent, true);
        assert!(has(&on, "search_web"), "{on:?}");
        assert!(has(&on, "web_fetch"), "{on:?}");
    }

    #[test]
    fn page_fetching_arrives_with_search_and_not_on_its_own() {
        // A model reaches for `web_fetch` after a search hands it a link.
        // Advertised on its own it would invite guessed URLs.
        assert!(!has(
            &registry_for(ToolMode::Agent, false).names(),
            "web_fetch"
        ));
        assert!(has(
            &registry_for(ToolMode::Agent, true).names(),
            "web_fetch"
        ));
    }

    #[test]
    fn agent_mode_carries_read_file() {
        assert!(has(
            &registry_for(ToolMode::Agent, false).names(),
            "read_file"
        ));
    }

    /// The composer sends a checked skill's body inline, so the tools are for the
    /// skills the user did not check. That path only exists with tools, so Chat
    /// mode must not advertise them.
    #[test]
    fn the_skill_tools_are_agent_only() {
        for mode in [ToolMode::Chat] {
            let names = registry_for(mode, true).names();
            assert!(!has(&names, "skill_read"), "{names:?}");
            assert!(!has(&names, "skill_manage"), "{names:?}");
            assert!(!has(&names, "skill_write"), "{names:?}");
            assert!(!has(&names, "skill_run"), "{names:?}");
        }
        let names = registry_for(ToolMode::Agent, false).names();
        for tool in ["skill_read", "skill_manage", "skill_write", "skill_run"] {
            assert!(has(&names, tool), "{tool} missing: {names:?}");
        }
    }

    /// Reading and managing skills have the expected effects for cache behavior;
    /// access levels explicitly determine whether either tool asks.
    #[test]
    fn reading_a_skill_is_a_read_and_saving_one_is_a_write() {
        let registry = registry_for(ToolMode::Agent, false);
        let effect = |name: &str| registry.get(name).expect("registered").effect;
        assert_eq!(effect("skill_read"), Effect::Read);
        assert_eq!(effect("skill_manage"), Effect::Write);
        assert_eq!(effect("skill_write"), Effect::Write);
        assert_eq!(effect("skill_run"), Effect::Write);
    }

    #[test]
    fn search_is_added_alongside_the_agent_tools_rather_than_replacing_them() {
        assert_eq!(
            registry_for(ToolMode::Agent, true).names(),
            listed(&[
                "ask_user",
                "delete_file",
                "edit_file",
                "edit_lines",
                "glob",
                "grep",
                "list_dir",
                "move_file",
                "read_file",
                "run_terminal",
                "schedule_job",
                "search_web",
                "skill_manage",
                "skill_read",
                "skill_run",
                "skill_write",
                "sub_agent",
                "subagent_wait",
                "terminal_kill",
                "terminal_output",
                "terminal_status",
                "todo",
                "web_fetch",
                "write_document",
                "write_file"
            ])
        );
    }

    /// A sub-agent gets every tool its parent has except the two that make up
    /// delegation -- spawning and waiting on a spawn. Both are withheld together:
    /// an agent that cannot start another has nothing to wait for, and waiting on a
    /// sibling it cannot see would be a door onto another run's work. Delegation is
    /// one level deep by construction, not by a depth counter checked at runtime.
    #[test]
    fn a_sub_agent_cannot_spawn_another_sub_agent() {
        let names = registry_for_with(ToolMode::Agent, true, false).names();
        assert!(!has(&names, "sub_agent"), "{names:?}");
        assert!(!has(&names, "subagent_wait"), "{names:?}");
        // Everything else it needs to do work is still there.
        for tool in ["read_file", "write_file", "run_terminal", "search_web"] {
            assert!(has(&names, tool), "{tool} missing: {names:?}");
        }
    }

    /// The gap between a parent's tool set and a sub-agent's is exactly the
    /// delegation pair, so a future addition to the agent tools is not silently
    /// withheld.
    #[test]
    fn the_only_difference_is_the_delegation_pair() {
        let parent = registry_for_with(ToolMode::Agent, true, true).names();
        let child = registry_for_with(ToolMode::Agent, true, false).names();
        let difference = parent
            .into_iter()
            .filter(|name| !child.contains(name))
            .collect::<Vec<_>>();
        assert_eq!(difference, listed(&["sub_agent", "subagent_wait"]));
    }

    #[test]
    fn the_tool_order_is_by_name_and_not_registration_order() {
        // Cache invariant: the same tool set must always serialize identically,
        // whichever order the switches happened to add them in.
        let names = |mode: ToolMode, search: bool| registry_for(mode, search).names();
        assert_eq!(
            names(ToolMode::Agent, true),
            listed(&[
                "ask_user",
                "delete_file",
                "edit_file",
                "edit_lines",
                "glob",
                "grep",
                "list_dir",
                "move_file",
                "read_file",
                "run_terminal",
                "schedule_job",
                "search_web",
                "skill_manage",
                "skill_read",
                "skill_run",
                "skill_write",
                "sub_agent",
                "subagent_wait",
                "terminal_kill",
                "terminal_output",
                "terminal_status",
                "todo",
                "web_fetch",
                "write_document",
                "write_file"
            ])
        );
        assert_eq!(
            names(ToolMode::Agent, false),
            listed(&[
                "ask_user",
                "delete_file",
                "edit_file",
                "edit_lines",
                "glob",
                "grep",
                "list_dir",
                "move_file",
                "read_file",
                "run_terminal",
                "schedule_job",
                "skill_manage",
                "skill_read",
                "skill_run",
                "skill_write",
                "sub_agent",
                "subagent_wait",
                "terminal_kill",
                "terminal_output",
                "terminal_status",
                "todo",
                "write_document",
                "write_file"
            ])
        );
    }
}
