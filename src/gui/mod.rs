//! The egui GUI mode (`--gui` / `PERSUADER_GUI`), behind the optional `gui`
//! cargo feature. See `docs/gui-implementation-plan.md` for the design.
//!
//! [`handle_dispatch`] is the `--gui` branch of `run()`. It builds the Coder
//! through the same [`AgentSetup`](crate::acp::AgentSetup) the ACP branch uses
//! (so MCP, LSP, memory and team wiring stay identical across frontends),
//! attaches the [`GuiObserver`](observer::GuiObserver), and hands both to the
//! eframe app, which owns the window and an embedded tokio runtime. Without
//! the feature compiled in, the branch prints a build hint to stderr and keeps
//! working on the terminal — stdout is never used by the GUI itself.

use crate::acp::AgentSetup;

#[cfg(feature = "gui")]
pub(crate) mod app;
#[cfg(feature = "gui")]
pub(crate) mod observer;
#[cfg(feature = "gui")]
pub(crate) mod state;

/// Runs the GUI branch of `run()`.
///
/// With the feature: opens the egui window and blocks until it closes.
/// Without it: explains how to get the GUI and returns, so the caller keeps
/// its terminal workflow. Neither path panics.
pub(crate) async fn handle_dispatch(setup: AgentSetup) -> anyhow::Result<()> {
    #[cfg(feature = "gui")]
    {
        use std::sync::Arc;

        use anyhow::Context;

        use crate::acp::SessionFactory;
        use crate::gui::app::PersuaderApp;
        use crate::gui::observer::GuiObserver;

        // One session per window (Phase 3 scope): the cwd of the run, with no
        // editor-supplied MCP servers like the ACP path gets.
        let cwd = std::env::current_dir().context("failed to resolve the working directory")?;
        let mut coder = setup
            .create(&cwd, serde_json::Map::new())
            .await
            .context("failed to build the GUI session")?;
        // The window cannot ask; what was always allowed runs already.
        for server in setup.project_mcp(&cwd, &serde_json::Map::new()).undecided() {
            eprintln!(
                "Warning: MCP server `{}` of .mcp.json was not started: allow it once in the terminal.",
                server.name
            );
        }
        // Team setup completes the coder once the observer is attached, the
        // same order the ACP session factory uses.
        setup.finish(&mut coder).await.context("failed to finish the GUI session")?;

        // Stream every observer callback into the channel; the app drains it
        // each frame. The terminal spinner would fight the window, so off.
        coder.spinner = false;
        let (observer, events) = GuiObserver::channel(4096);
        let sender = observer.sender();
        coder.observer = Some(Arc::new(observer));

        let app = PersuaderApp::new(Arc::new(std::sync::Mutex::new(coder)), events, sender);
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 700.0]),
            ..Default::default()
        };
        // eframe 0.38 owns its own event loop and is not a future; the
        // embedded runtime inside the app does the async work.
        eframe::run_native("Persuader", options, Box::new(move |_cc| Ok(Box::new(app))))
            .context("the GUI window failed to start (on Windows an outdated GPU driver is a common cause; see the glow fallback note in docs/gui-implementation-plan.md)")?;
        Ok(())
    }
    #[cfg(not(feature = "gui"))]
    {
        // Without the feature there is nothing to wire; the setup is accepted
        // so both build variants share one dispatch signature.
        let _setup = setup;
        eprintln!(
            "persuader was built without the gui feature; rebuild with \
             `--features gui` to get the egui window. Continuing on the \
             terminal instead."
        );
        Ok(())
    }
}