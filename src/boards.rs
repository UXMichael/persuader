//! A team works on a Kanban board (`--board`): it takes one work item after the
//! other out of the lane "Ready", see [`persuader_boards`] for the lanes and rules.
//!
//! `/board next` works on one item: [`work_next`] claims it, asks the lead to do it
//! ([`BOARD_ITEM`](crate::prompts::BOARD_ITEM)) and moves it on once the answer is
//! complete. Clients call it as long as the board has work, so that every item is a
//! turn of its own with its usage and undo steps. `/board watch` does the same in the
//! terminal and waits for new items.
//!
//! While an item is worked on, the agents have the tools of
//! [`crate::tools::builtin::board`]. They change only this board, which the user opened
//! for exactly that, so they need no approval; everything the team does for an item
//! asks as in a chat. The lead's report counts only when its answer has ended, because
//! edits can follow it.

use anyhow::{Context, Result, bail};
use persuader_boards::{Author, Board, Boards, Draft, Item, Lane};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::cli::args::Args;
use crate::cli::commands::parse_command;
use crate::coders::Coder;
use crate::prompts::{BOARD_ITEM, BOARD_UNFINISHED};
use crate::team::TeamConfig;

/// How often `/board watch` looks for new items.
pub const WATCH_INTERVAL: Duration = Duration::from_secs(2);
/// Comments of an item the team gets to read, the latest ones.
const MAX_COMMENTS: usize = 30;
/// Most of an answer that becomes a comment.
const MAX_ANSWER_CHARS: usize = 4_000;

const UNFINISHED: &str = "The team ended its work without saying that the work item is finished. Check it, then move it to Review or back to Ready.";
const STOPPED: &str =
    "The team was stopped by an error. It goes on with this work item when you start it again.";

/// What the lead says about its item at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    Done,
    Blocked,
}

struct Work {
    item: u64,
    report: Option<Report>,
}

struct Shared {
    boards: Boards,
    id: String,
    /// The item in progress.
    work: Mutex<Option<Work>>,
}

impl Shared {
    fn work(&self) -> MutexGuard<'_, Option<Work>> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// An agent's access to the board its team works on.
#[derive(Clone)]
pub struct BoardLink {
    shared: Arc<Shared>,
    agent: String,
    lead: bool,
}

/// Ends the work on an item, also when the turn is cancelled.
struct Working<'a>(&'a Shared);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        *self.0.work() = None;
    }
}

impl BoardLink {
    /// The board `id` of the project in `folder`, for the lead of `team`.
    pub fn open(boards: Boards, id: &str, team: &TeamConfig) -> Result<Self> {
        boards.read(id)?;
        Ok(Self {
            shared: Arc::new(Shared {
                boards,
                id: id.to_string(),
                work: Mutex::new(None),
            }),
            agent: team.lead_name.clone(),
            lead: true,
        })
    }

    pub fn for_member(&self, name: &str) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            agent: name.to_string(),
            lead: false,
        }
    }

    /// Whether the agent leads the team: only the lead plans and reports.
    pub fn is_lead(&self) -> bool {
        self.lead
    }

    pub fn board(&self) -> Result<Board> {
        self.shared.boards.read(&self.shared.id)
    }

    /// The item in progress.
    pub fn current(&self) -> Option<u64> {
        self.shared.work().as_ref().map(|work| work.item)
    }

    fn update<T>(&self, change: impl FnOnce(&mut Board) -> Result<T>) -> Result<T> {
        self.shared.boards.update(&self.shared.id, change)
    }

    fn author(&self) -> Author {
        Author::Agent {
            name: self.agent.clone(),
        }
    }

    fn working(&self) -> Result<u64> {
        self.current().context("no work item is in progress")
    }

    pub fn comment(&self, text: &str) -> Result<()> {
        let item = self.working()?;
        self.update(|board| board.comment(item, self.author(), text))
    }

    /// Adds a part of the current item to the plan and returns its number.
    pub fn plan(&self, draft: Draft) -> Result<u64> {
        let item = self.working()?;
        self.update(|board| board.plan(item, draft, &self.agent))
    }

    pub fn report(&self, report: Report, text: &str) -> Result<()> {
        self.comment(text)?;
        if let Some(work) = self.shared.work().as_mut() {
            work.report = Some(report);
        }
        Ok(())
    }

    fn reported(&self) -> Option<Report> {
        self.shared.work().as_ref().and_then(|work| work.report)
    }
}

/// The team of the board `id` of the project in `folder`.
pub fn team_of(args: &Args, folder: &Path, id: &str) -> Result<TeamConfig> {
    let board = Boards::of(folder)?.read(id)?;
    let Some(team) = &board.team else {
        bail!("the board `{}` has no team", board.name);
    };
    TeamConfig::find(args, team)
        .with_context(|| format!("the team of the board `{}` cannot work", board.name))
}

/// What a message asks the team of the board to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Next,
    Watch,
}

impl Request {
    pub fn parse(text: &str) -> Option<Self> {
        let command = parse_command(text).filter(|command| command.name == "board")?;
        match command.arguments.as_str() {
            "next" => Some(Self::Next),
            "watch" => Some(Self::Watch),
            _ => None,
        }
    }
}

/// `#3 Bug: The export fails`
pub fn heading(item: &Item) -> String {
    format!("#{} {}: {}", item.id, item.kind.title(), item.title)
}

/// The board as text, for the model and `/board`.
pub fn overview(board: &Board) -> String {
    let mut lines = vec![format!(
        "Board: {} (team: {})",
        board.name,
        board.team.as_deref().unwrap_or("none")
    )];
    for lane in Lane::ALL {
        lines.push(format!("\n{}:", lane.title()));
        let before = lines.len();
        for item in board.lane(lane) {
            let part = item.parent.map(|parent| format!(" (part of #{parent})"));
            let note = if item.blocked {
                " [needs the user]"
            } else if lane == Lane::InProgress && board.is_waiting(item.id) {
                " [waits for its parts]"
            } else {
                ""
            };
            lines.push(format!(
                "- {}{}{note}",
                heading(item),
                part.unwrap_or_default()
            ));
        }
        if lines.len() == before {
            lines.push("(empty)".to_string());
        }
    }
    lines.join("\n")
}

/// Everything about an item, for the model.
pub fn describe(board: &Board, item: &Item) -> String {
    let mut parts = vec![heading(item)];
    if !item.description.is_empty() {
        parts.push(item.description.clone());
    }
    if let Some(parent) = item.parent.and_then(|id| board.item(id).ok()) {
        parts.push(format!(
            "It is a part of {}\n{}",
            heading(parent),
            parent.description
        ));
        let others: Vec<String> = board
            .parts(parent.id)
            .filter(|part| part.id != item.id)
            .map(|part| format!("- {} ({})", heading(part), part.lane.title()))
            .collect();
        if !others.is_empty() {
            parts.push(format!("The other parts:\n{}", others.join("\n")));
        }
    }
    let own: Vec<String> = board
        .parts(item.id)
        .map(|part| format!("- {} ({})", heading(part), part.lane.title()))
        .collect();
    if !own.is_empty() {
        parts.push(format!("Its parts:\n{}", own.join("\n")));
    }
    if !item.comments.is_empty() {
        let skipped = item.comments.len().saturating_sub(MAX_COMMENTS);
        let comments: Vec<String> = item.comments[skipped..]
            .iter()
            .map(|comment| format!("[{}] {}", comment.author.name(), comment.text))
            .collect();
        parts.push(format!(
            "Comments, oldest first:\n{}",
            comments.join("\n\n")
        ));
    }
    parts.join("\n\n")
}

/// Lets the team of `coder` work on the next item. Returns `false` when there is none.
///
/// `say` shows the user what happens, `explain` words an error of the LLM. After such
/// an error the board is stopped, so that the team does not fail with every item.
pub async fn work_next(
    coder: &mut Coder,
    say: &dyn Fn(&str),
    explain: &dyn Fn(anyhow::Error, &Coder) -> String,
) -> Result<bool> {
    let Some(link) = coder.board.clone() else {
        bail!("start persuader with --board <board> to work on a board");
    };
    let shared = &link.shared;
    let _only_team = shared.boards.work(&shared.id)?;
    let Some(item) = shared.boards.claim(&shared.id)? else {
        return Ok(false);
    };
    // What was said about the last item only distracts from this one.
    coder.reset();
    if let Some(team) = &coder.tools.team {
        team.reset();
    }
    if coder.chat_mode == "architect" {
        // Nobody is there to accept a plan.
        coder.chat_mode = "code".to_string();
    }
    *shared.work() = Some(Work {
        item: item.id,
        report: None,
    });
    let _working = Working(shared);
    say(&heading(&item));

    let board = link.board()?;
    let request = BOARD_ITEM
        .text()
        .trim_end()
        .replace("{board}", &board.name)
        // Last: the user's text is no template.
        .replace("{item}", &describe(&board, &item));
    let mut answer = coder.send(&request).await;
    let unfinished = || {
        let waiting = link.board().is_ok_and(|board| board.is_waiting(item.id));
        link.reported().is_none() && !waiting
    };
    if answer.is_ok() && unfinished() {
        let request = BOARD_UNFINISHED
            .text()
            .trim_end()
            .replace("{id}", &item.id.to_string());
        answer = coder.send(&request).await;
    }
    coder.pending_shell_commands.clear();
    // The user may have deleted the item meanwhile; then there is nothing to say.
    let is_there = |board: &Board| board.item(item.id).is_ok();
    let answer = match answer {
        Ok(answer) => answer,
        Err(error) => {
            let problem = explain(error, coder);
            link.update(|board| {
                if is_there(board) {
                    let text = format!("{STOPPED}\n\n{problem}");
                    // Too long to be a comment, it is still in the chat.
                    let _ = board.comment(item.id, Author::System, &text);
                }
                board.stop(&problem);
                Ok(())
            })?;
            bail!("{problem}");
        }
    };
    let report = link.reported();
    let lane = link.update(|board| {
        if !is_there(board) {
            return Ok(None);
        }
        match report {
            Some(Report::Done) => board.finish(item.id)?,
            Some(Report::Blocked) => {
                board.block(item.id)?;
                Lane::InProgress
            }
            None if board.is_waiting(item.id) => Lane::InProgress,
            None => {
                let answer: String = answer.chars().take(MAX_ANSWER_CHARS).collect();
                if !answer.trim().is_empty() {
                    board.comment(item.id, link.author(), &answer)?;
                }
                board.comment(item.id, Author::System, UNFINISHED)?;
                board.block(item.id)?;
                Lane::InProgress
            }
        };
        Ok(Some(board.item(item.id)?.clone()))
    })?;
    if let Some(item) = lane {
        let state = if item.blocked { ", needs you" } else { "" };
        say(&format!("#{}: {}{state}", item.id, item.lane.title()));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::models::ModelSettings;
    use crate::llm::{LlmResponse, MockBackend, ToolCallRequest};
    use crate::team::Team;
    use persuader_boards::{Change, Kind};
    use serde_json::{Value, json};

    const TEAM: &str = "web";

    fn mock(replies: impl IntoIterator<Item = LlmResponse>) -> Arc<MockBackend> {
        Arc::new(MockBackend::with_responses(replies))
    }

    fn text(text: &str) -> LlmResponse {
        LlmResponse {
            text: text.into(),
            ..Default::default()
        }
    }

    fn call(name: &str, arguments: Value) -> LlmResponse {
        LlmResponse {
            tool_calls: vec![ToolCallRequest {
                id: "1".into(),
                name: name.into(),
                arguments: arguments.to_string(),
            }],
            ..Default::default()
        }
    }

    fn report(status: &str) -> LlmResponse {
        call(
            "board_report",
            json!({"status": status, "comment": format!("It is {status}.")}),
        )
    }

    struct Project {
        temp: tempfile::TempDir,
        boards: Boards,
    }

    impl Project {
        fn new(items: &[&str]) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let boards = Boards::in_state_dir(&temp.path().join("state"), temp.path());
            boards.create("shop", Some(TEAM.into()), false).unwrap();
            let project = Self { temp, boards };
            for title in items {
                project.apply(Change::Add {
                    draft: Draft {
                        kind: Kind::UserStory,
                        title: (*title).into(),
                        description: "{board}".into(),
                    },
                    lane: Lane::Ready,
                });
            }
            project
        }

        fn apply(&self, change: Change) {
            let id = "board-shop";
            self.boards.update(id, |board| board.apply(change)).unwrap();
        }

        fn board(&self) -> Board {
            self.boards.read("board-shop").unwrap()
        }

        fn lead(&self, backend: &Arc<MockBackend>) -> Coder {
            let mut coder = self.coder(backend);
            let config = TeamConfig::parse(&json!({
                "lead": {"prompt": "Lead."},
                "agents": {"coder": {"prompt": "Code."}},
            }))
            .unwrap();
            coder.board =
                Some(BoardLink::open(self.boards.clone(), "board-shop", &config).unwrap());
            coder
        }

        fn coder(&self, backend: &Arc<MockBackend>) -> Coder {
            let mut coder = Coder::new(
                self.temp.path().to_path_buf(),
                ModelSettings::from_name("sonnet", Some("diff")),
                Box::new(Arc::clone(backend)),
                None,
            );
            coder.auto_commits = false;
            coder.stream = false;
            coder
        }
    }

    async fn next(coder: &mut Coder) -> Result<bool> {
        work_next(coder, &|_| {}, &|error, _| format!("{error:#}")).await
    }

    #[tokio::test]
    async fn the_team_comments_and_hands_the_item_over() {
        let project = Project::new(&["Export"]);
        let backend = mock([
            call("board_comment", json!({"text": "Found the cause."})),
            report("done"),
            text("### a.txt\n<<<<<<< SEARCH\n=======\nnew\n>>>>>>> REPLACE"),
        ]);
        let mut lead = project.lead(&backend);
        assert!(next(&mut lead).await.unwrap());

        let board = project.board();
        let item = board.item(1).unwrap();
        assert_eq!((item.lane, item.blocked), (Lane::Review, false));
        let comments: Vec<_> = item
            .comments
            .iter()
            .map(|comment| (comment.author.name(), comment.text.as_str()))
            .collect();
        assert_eq!(
            comments,
            [
                ("teamlead", "Found the cause."),
                ("teamlead", "It is done.")
            ]
        );
        // Edits after the report are written, too.
        assert!(project.temp.path().join("a.txt").exists());
        let request = backend.requests.lock().unwrap()[0]
            .last()
            .unwrap()
            .content
            .clone();
        assert!(request.contains("#1 User story: Export") && request.contains("{board}"));

        assert!(!next(&mut lead).await.unwrap());
        // Without an item in progress there are no tools for it.
        assert!(lead.board.as_ref().unwrap().current().is_none());
    }

    #[tokio::test]
    async fn an_item_becomes_a_plan_that_is_worked_off() {
        let project = Project::new(&["Shop"]);
        let part = |title: &str| {
            call(
                "board_create_item",
                json!({"type": "task", "title": title, "description": "Do it."}),
            )
        };
        let backend = mock([
            part("Cart"),
            part("Checkout"),
            text("Planned."),
            report("done"),
            text("Cart is there."),
            report("done"),
            text("Checkout is there."),
        ]);
        let mut lead = project.lead(&backend);
        assert!(next(&mut lead).await.unwrap());
        let board = project.board();
        assert_eq!(board.item(1).unwrap().lane, Lane::InProgress);
        assert_eq!(board.lane(Lane::Ready).count(), 2);

        assert!(next(&mut lead).await.unwrap());
        // The history of the epic is gone, but the item says what it belongs to.
        let last = backend.requests.lock().unwrap()[3].clone();
        let user: Vec<_> = last
            .iter()
            .filter(|message| message.content.contains("#2 Task: Cart"))
            .collect();
        assert_eq!(user.len(), 1);
        assert!(user[0].content.contains("part of #1 User story: Shop"));
        assert!(!last.iter().any(|message| message.content == "Planned."));

        assert!(next(&mut lead).await.unwrap());
        assert!(!next(&mut lead).await.unwrap());
        assert_eq!(project.board().lane(Lane::Review).count(), 3);
    }

    #[tokio::test]
    async fn without_a_report_the_team_is_asked_once_and_then_the_user_decides() {
        let project = Project::new(&["a", "b"]);
        let backend = mock([
            text("Which color?"),
            text("I said: which color?"),
            text("Hm."),
            report("blocked"),
            text("Waiting."),
        ]);
        let mut lead = project.lead(&backend);
        assert!(next(&mut lead).await.unwrap());
        let board = project.board();
        let item = board.item(1).unwrap();
        assert_eq!((item.lane, item.blocked), (Lane::InProgress, true));
        assert_eq!(item.comments[0].text, "I said: which color?");
        assert_eq!(item.comments[1].text, UNFINISHED);

        assert!(next(&mut lead).await.unwrap());
        assert!(project.board().item(2).unwrap().blocked);
        assert!(!next(&mut lead).await.unwrap());
    }

    #[tokio::test]
    async fn an_error_stops_the_board_and_keeps_the_item_for_the_next_start() {
        let project = Project::new(&["a", "b"]);
        // The mock has no answer left.
        let backend = mock([]);
        let mut lead = project.lead(&backend);
        assert!(next(&mut lead).await.is_err());
        let board = project.board();
        assert!(!board.active && board.problem.is_some());
        let item = board.item(1).unwrap();
        assert_eq!((item.lane, item.blocked), (Lane::InProgress, false));
        assert!(item.comments[0].text.starts_with(STOPPED));
        assert_eq!(board.item(2).unwrap().lane, Lane::Ready);
        assert!(lead.board.as_ref().unwrap().current().is_none());

        let backend = mock([report("done"), text("Done.")]);
        let mut lead = project.lead(&backend);
        assert!(next(&mut lead).await.unwrap());
        assert_eq!(project.board().item(1).unwrap().lane, Lane::Review);
    }

    #[tokio::test]
    async fn members_comment_but_do_not_plan_or_report() {
        let project = Project::new(&["a"]);
        let lead_backend = mock([
            call(
                crate::team::TOOL,
                json!({"agent": "coder", "message": "Do it."}),
            ),
            report("done"),
            text("Done."),
        ]);
        let member_backend = mock([
            report("done"),
            call("board_comment", json!({"text": "Wrote the code."})),
            text("Ready."),
        ]);
        let mut lead = project.lead(&lead_backend);
        let mut member = project.coder(&member_backend);
        member.board = lead.board.as_ref().map(|board| board.for_member("coder"));
        let members = vec![("coder".to_string(), "Codes".to_string(), member)];
        lead.tools.team = Some(Team::assemble(TEAM, "teamlead", members));
        assert!(next(&mut lead).await.unwrap());

        let board = project.board();
        let authors: Vec<_> = board.items[0]
            .comments
            .iter()
            .map(|comment| comment.author.name())
            .collect();
        assert_eq!(authors, ["coder", "teamlead"]);
        let requests = member_backend.requests.lock().unwrap();
        let refused = &requests[1].last().unwrap().content;
        assert!(refused.contains("unknown tool"), "{refused}");
    }

    #[test]
    fn only_the_two_requests_start_work() {
        assert_eq!(Request::parse("/board next"), Some(Request::Next));
        assert_eq!(Request::parse(" /board  watch "), Some(Request::Watch));
        for other in ["/board", "/board nexts", "board next", "/boards next"] {
            assert_eq!(Request::parse(other), None, "{other}");
        }
    }
}
