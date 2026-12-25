//! Kanban boards: the user collects work items for a team of agents, and the team
//! works them off.
//!
//! The lane of an item is its state. The user writes items into [`Lane::Backlog`]
//! and moves what may be done to [`Lane::Ready`]. The team takes the next one
//! ([`Board::claim`]), which moves it to [`Lane::InProgress`], comments on what it does
//! and hands it over in [`Lane::Review`] ([`Board::finish`]). Only the user moves an
//! item to [`Lane::Done`].
//!
//! While the team works on an item it can split it into further items
//! ([`Board::plan`]). They are its plan: they go to the front of the lane Ready, and
//! the item they came from waits in progress until all of them are finished.
//!
//! The app and the command line tool use the same boards, see [`Boards`] for the
//! files. The rules are here, so that both keep to them.

mod store;

pub use store::{Boards, WorkerLock};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Most items the team may make out of one: a model that repeats itself must not
/// keep the team busy forever.
pub const MAX_PARTS: usize = 20;
/// How deep the team may split items: an epic into stories, a story into tasks.
const MAX_DEPTH: usize = 2;
const MAX_NAME_CHARS: usize = 60;
const MAX_TITLE_CHARS: usize = 200;
const MAX_TEXT_CHARS: usize = 20_000;

/// The state of an item, in the order of the lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Backlog,
    Ready,
    InProgress,
    Review,
    Done,
}

impl Lane {
    pub const ALL: [Self; 5] = [
        Self::Backlog,
        Self::Ready,
        Self::InProgress,
        Self::Review,
        Self::Done,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Backlog => "Backlog",
            Self::Ready => "Ready",
            Self::InProgress => "Work in Progress",
            Self::Review => "Review",
            Self::Done => "Done",
        }
    }

    /// Whether the team has nothing left to do.
    fn is_finished(self) -> bool {
        self >= Self::Review
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Epic,
    UserStory,
    Bug,
    Task,
}

impl Kind {
    pub const ALL: [Self; 4] = [Self::Epic, Self::UserStory, Self::Bug, Self::Task];

    pub fn title(self) -> &'static str {
        match self {
            Self::Epic => "Epic",
            Self::UserStory => "User story",
            Self::Bug => "Bug",
            Self::Task => "Task",
        }
    }

    /// The name in files and tool calls.
    pub fn id(self) -> &'static str {
        match self {
            Self::Epic => "epic",
            Self::UserStory => "user_story",
            Self::Bug => "bug",
            Self::Task => "task",
        }
    }
}

/// Who wrote something.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Author {
    User,
    /// An agent of the team by its name.
    Agent {
        name: String,
    },
    /// persuader itself, for example when a request failed.
    System,
}

impl Author {
    pub fn name(&self) -> &str {
        match self {
            Self::User => "user",
            Self::Agent { name } => name,
            Self::System => "persuader",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: Author,
    pub text: String,
    /// Seconds since 1970.
    pub time: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Unique on the board, also after other items were deleted.
    pub id: u64,
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub lane: Lane,
    /// The item the team made it out of.
    #[serde(default)]
    pub parent: Option<u64>,
    pub author: Author,
    /// The team cannot go on without the user; the last comment says why.
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub comments: Vec<Comment>,
    pub created: u64,
    /// Last change of the item or a comment.
    pub updated: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    /// The name of its file.
    pub id: String,
    pub name: String,
    /// The team that works on it: a name in `teams` of the config, or
    /// `default` for `team`.
    #[serde(default)]
    pub team: Option<String>,
    /// Whether the team starts by itself when there is something to do.
    #[serde(default)]
    pub active: bool,
    /// Why the team stopped, unless the user stopped it.
    #[serde(default)]
    pub problem: Option<String>,
    /// Whether the team works in a Git worktree of its own.
    #[serde(default)]
    pub separate: bool,
    /// The root of that worktree, once there is one.
    #[serde(default)]
    pub worktree: Option<String>,
    /// Goes up with every change.
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    next_item: u64,
    /// In the order they are shown in and worked off, lane by lane.
    #[serde(default)]
    pub items: Vec<Item>,
}

/// What an item is about, as the user or the team writes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Draft {
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

impl Draft {
    fn checked(self) -> Result<Self> {
        let title = one_line(&self.title);
        ensure!(!title.is_empty(), "a work item needs a title");
        Ok(Self {
            kind: self.kind,
            title: title.chars().take(MAX_TITLE_CHARS).collect(),
            description: text(&self.description)?,
        })
    }
}

/// Something the user does with a board.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Change {
    /// Renames the board.
    Rename {
        name: String,
    },
    /// Gives the board to another team, or to none.
    Assign {
        team: Option<String>,
    },
    /// Lets the team work or stops it, with the reason if something is wrong.
    Activate {
        on: bool,
        #[serde(default)]
        problem: Option<String>,
    },
    Add {
        draft: Draft,
        lane: Lane,
    },
    Edit {
        item: u64,
        draft: Draft,
    },
    /// Moves an item in front of `before`, or to the end of the lane.
    Move {
        item: u64,
        lane: Lane,
        #[serde(default)]
        before: Option<u64>,
    },
    Comment {
        item: u64,
        text: String,
    },
    Delete {
        item: u64,
    },
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text(text: &str) -> Result<String> {
    let text = text.trim();
    ensure!(
        text.chars().count() <= MAX_TEXT_CHARS,
        "the text is longer than {MAX_TEXT_CHARS} characters; put the details into a file of the project"
    );
    Ok(text.to_string())
}

impl Board {
    fn new(id: String, name: &str, team: Option<String>, separate: bool) -> Result<Self> {
        Ok(Self {
            id,
            name: board_name(name)?,
            active: team.is_some(),
            team,
            problem: None,
            separate,
            worktree: None,
            revision: 0,
            next_item: 1,
            items: Vec::new(),
        })
    }

    pub fn item(&self, id: u64) -> Result<&Item> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .with_context(|| format!("there is no work item #{id} on the board"))
    }

    fn item_mut(&mut self, id: u64) -> Result<&mut Item> {
        self.items
            .iter_mut()
            .find(|item| item.id == id)
            .with_context(|| format!("there is no work item #{id} on the board"))
    }

    pub fn lane(&self, lane: Lane) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |item| item.lane == lane)
    }

    /// The items the team made out of `id`.
    pub fn parts(&self, id: u64) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(move |item| item.parent == Some(id))
    }

    /// Whether items made out of `id` are still to be done.
    pub fn is_waiting(&self, id: u64) -> bool {
        self.parts(id).any(|part| !part.lane.is_finished())
    }

    /// Does what the user wants.
    pub fn apply(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Rename { name } => self.name = board_name(&name)?,
            Change::Assign { team } => {
                self.active = team.is_some();
                self.team = team;
                self.problem = None;
            }
            Change::Activate { on, problem } => {
                ensure!(!on || self.team.is_some(), "the board has no team");
                self.active = on;
                self.problem = problem.filter(|_| !on);
            }
            Change::Add { draft, lane } => {
                self.add(draft.checked()?, lane, None, Author::User);
            }
            Change::Edit { item, draft } => {
                let draft = draft.checked()?;
                let item = self.item_mut(item)?;
                item.kind = draft.kind;
                item.title = draft.title;
                item.description = draft.description;
                item.updated = now();
            }
            Change::Move { item, lane, before } => self.shift(item, lane, before)?,
            Change::Comment { item, text } => self.comment(item, Author::User, &text)?,
            Change::Delete { item } => {
                let parent = self.item(item)?.parent;
                self.items.retain(|other| other.id != item);
                // The parts stay: their work may have begun.
                for other in &mut self.items {
                    if other.parent == Some(item) {
                        other.parent = None;
                    }
                }
                self.finish_parent(parent);
            }
        }
        Ok(())
    }

    fn add(&mut self, draft: Draft, lane: Lane, parent: Option<u64>, author: Author) -> u64 {
        let id = self.next_item.max(1);
        self.next_item = id + 1;
        let time = now();
        self.items.push(Item {
            id,
            kind: draft.kind,
            title: draft.title,
            description: draft.description,
            lane,
            parent,
            author,
            blocked: false,
            comments: Vec::new(),
            created: time,
            updated: time,
        });
        id
    }

    /// The user moves an item. That also answers what blocked it.
    fn shift(&mut self, id: u64, lane: Lane, before: Option<u64>) -> Result<()> {
        if before == Some(id) {
            return Ok(());
        }
        let index = self
            .items
            .iter()
            .position(|item| item.id == id)
            .with_context(|| format!("there is no work item #{id} on the board"))?;
        let mut item = self.items.remove(index);
        if item.lane != lane {
            item.lane = lane;
            item.blocked = false;
            item.updated = now();
        }
        let parent = item.parent;
        // One that has left the lane meanwhile is no place any more.
        let place = before.and_then(|before| {
            self.items
                .iter()
                .position(|other| other.id == before && other.lane == lane)
        });
        self.items.insert(place.unwrap_or(self.items.len()), item);
        self.finish_parent(parent);
        Ok(())
    }

    pub fn comment(&mut self, id: u64, author: Author, comment: &str) -> Result<()> {
        let comment = text(comment)?;
        ensure!(!comment.is_empty(), "the comment is empty");
        let item = self.item_mut(id)?;
        let time = now();
        item.comments.push(Comment {
            author,
            text: comment,
            time,
        });
        item.updated = time;
        Ok(())
    }

    /// What the team does next: first what it has begun, then what is ready.
    fn next(&self) -> Option<u64> {
        let begun = self
            .lane(Lane::InProgress)
            .find(|item| !item.blocked && !self.is_waiting(item.id));
        begun
            .or_else(|| self.lane(Lane::Ready).next())
            .map(|item| item.id)
    }

    /// Whether the team has something to do and may do it.
    pub fn has_work(&self) -> bool {
        self.active && self.team.is_some() && self.next().is_some()
    }

    /// Moves the next item to "in progress" and returns it.
    pub fn claim(&mut self) -> Option<Item> {
        let id = self.next()?;
        let item = self.item_mut(id).ok()?;
        if item.lane != Lane::InProgress {
            item.lane = Lane::InProgress;
            item.updated = now();
        }
        item.blocked = false;
        Some(item.clone())
    }

    /// Adds an item that the team makes out of `parent`, which it is working on.
    pub fn plan(&mut self, parent: u64, draft: Draft, agent: &str) -> Result<u64> {
        let draft = draft.checked()?;
        let mut depth = 1;
        let mut above = self.item(parent)?.parent;
        while let Some(id) = above {
            depth += 1;
            above = self.item(id).ok().and_then(|item| item.parent);
        }
        ensure!(
            depth <= MAX_DEPTH,
            "#{parent} is already a part of a part; do it without splitting it further"
        );
        ensure!(
            self.parts(parent).count() < MAX_PARTS,
            "#{parent} already has {MAX_PARTS} parts; use larger ones"
        );
        if let Some(known) = self
            .parts(parent)
            .find(|part| part.title.to_lowercase() == draft.title.to_lowercase())
        {
            bail!("#{} already has this title", known.id);
        }
        let author = Author::Agent {
            name: agent.to_string(),
        };
        let id = self.add(draft, Lane::Ready, Some(parent), author);
        // Behind the other parts, but before everything else that is ready: the team
        // completes what it has begun.
        if let Some(item) = self.items.pop() {
            let place = self
                .items
                .iter()
                .position(|other| other.lane == Lane::Ready && other.parent != Some(parent));
            self.items.insert(place.unwrap_or(self.items.len()), item);
        }
        Ok(id)
    }

    /// The team is done with an item: it goes to the review, or waits for its parts.
    /// Returns where it is now; the user may have moved it meanwhile.
    pub fn finish(&mut self, id: u64) -> Result<Lane> {
        let waiting = self.is_waiting(id);
        let item = self.item_mut(id)?;
        if item.lane == Lane::InProgress && !waiting {
            item.lane = Lane::Review;
            item.blocked = false;
            item.updated = now();
        }
        let (lane, parent) = (item.lane, item.parent);
        self.finish_parent(parent);
        Ok(lane)
    }

    /// The team cannot go on with an item before the user has done something.
    pub fn block(&mut self, id: u64) -> Result<()> {
        let item = self.item_mut(id)?;
        if item.lane == Lane::InProgress {
            item.blocked = true;
            item.updated = now();
        }
        Ok(())
    }

    /// Stops the team because of `problem`, so that it does not fail with one item
    /// after the other.
    pub fn stop(&mut self, problem: &str) {
        self.active = false;
        self.problem = Some(problem.to_string());
    }

    /// Hands an item over once all its parts are finished, and then the one above it.
    fn finish_parent(&mut self, parent: Option<u64>) {
        let Some(id) = parent else { return };
        if self.is_waiting(id) || self.parts(id).next().is_none() {
            return;
        }
        let Ok(item) = self.item_mut(id) else { return };
        if item.lane != Lane::InProgress || item.blocked {
            return;
        }
        item.lane = Lane::Review;
        item.updated = now();
        let above = item.parent;
        self.finish_parent(above);
    }
}

fn board_name(name: &str) -> Result<String> {
    let name = one_line(name);
    ensure!(!name.is_empty(), "a board needs a name");
    ensure!(
        name.chars().count() <= MAX_NAME_CHARS,
        "the name of the board is longer than {MAX_NAME_CHARS} characters"
    );
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(title: &str) -> Draft {
        Draft {
            kind: Kind::Task,
            title: title.to_string(),
            description: String::new(),
        }
    }

    fn board(items: &[(&str, Lane)]) -> Board {
        let mut board = Board::new("web".into(), "Web", Some("web".into()), false).unwrap();
        for (title, lane) in items {
            let (draft, lane) = (draft(title), *lane);
            board.apply(Change::Add { draft, lane }).unwrap();
        }
        board
    }

    fn order(board: &Board, lane: Lane) -> Vec<u64> {
        board.lane(lane).map(|item| item.id).collect()
    }

    #[test]
    fn the_team_takes_only_what_is_ready_and_hands_it_over_for_review() {
        let mut board = board(&[
            ("idea", Lane::Backlog),
            ("a", Lane::Ready),
            ("b", Lane::Ready),
        ]);
        assert!(board.has_work());
        let item = board.claim().unwrap();
        assert_eq!((item.id, item.lane), (2, Lane::InProgress));
        // After a crash it goes on with the same one.
        assert_eq!(board.claim().unwrap().id, 2);
        assert_eq!(board.finish(2).unwrap(), Lane::Review);
        assert_eq!(board.claim().unwrap().id, 3);
        board.finish(3).unwrap();
        assert!(board.claim().is_none() && !board.has_work());
        assert_eq!(order(&board, Lane::Backlog), [1]);
        assert_eq!(order(&board, Lane::Done), [0; 0]);
    }

    #[test]
    fn a_plan_is_worked_off_before_other_items_and_completes_its_epic() {
        let mut board = board(&[("epic", Lane::Ready), ("later", Lane::Ready)]);
        board.claim().unwrap();
        let first = board.plan(1, draft("first"), "lead").unwrap();
        let second = board.plan(1, draft("second"), "lead").unwrap();
        assert!(board.plan(1, draft("Second"), "lead").is_err());
        assert_eq!(order(&board, Lane::Ready), [first, second, 2]);

        // The epic waits, whatever the team says about it.
        assert_eq!(board.finish(1).unwrap(), Lane::InProgress);
        for id in [first, second] {
            assert_eq!(board.item(1).unwrap().lane, Lane::InProgress);
            assert_eq!(board.claim().unwrap().id, id);
            board.finish(id).unwrap();
        }
        assert_eq!(board.item(1).unwrap().lane, Lane::Review);
        assert_eq!(board.claim().unwrap().id, 2);
    }

    #[test]
    fn the_size_of_a_plan_is_limited() {
        let mut board = board(&[("epic", Lane::Ready)]);
        let story = board.plan(1, draft("story"), "lead").unwrap();
        let task = board.plan(story, draft("task"), "lead").unwrap();
        assert!(board.plan(task, draft("step"), "lead").is_err());
        for number in 1..MAX_PARTS {
            board.plan(1, draft(&format!("{number}")), "lead").unwrap();
        }
        assert!(board.plan(1, draft("one more"), "lead").is_err());
        assert!(board.plan(99, draft("x"), "lead").is_err());
        assert!(board.plan(story, draft(" "), "lead").is_err());
    }

    #[test]
    fn a_blocked_item_waits_for_the_user_but_not_the_others() {
        let mut board = board(&[("a", Lane::Ready), ("b", Lane::Ready)]);
        board.claim().unwrap();
        board.block(1).unwrap();
        assert_eq!(board.claim().unwrap().id, 2);
        board.finish(2).unwrap();
        assert!(!board.has_work());
        let ready = Change::Move {
            item: 1,
            lane: Lane::Ready,
            before: None,
        };
        board.apply(ready).unwrap();
        assert!(!board.item(1).unwrap().blocked);
        assert_eq!(board.claim().unwrap().id, 1);
    }

    #[test]
    fn what_the_user_moved_meanwhile_stays_there() {
        let mut board = board(&[("a", Lane::Ready), ("b", Lane::Ready), ("c", Lane::Ready)]);
        board.claim().unwrap();
        let shift = |item, lane, before| Change::Move { item, lane, before };
        board.apply(shift(1, Lane::Backlog, None)).unwrap();
        assert_eq!(board.finish(1).unwrap(), Lane::Backlog);
        board.block(1).unwrap();
        assert!(!board.item(1).unwrap().blocked);

        board.apply(shift(3, Lane::Ready, Some(2))).unwrap();
        assert_eq!(order(&board, Lane::Ready), [3, 2]);
        // #1 is in another lane.
        board.apply(shift(3, Lane::Ready, Some(1))).unwrap();
        assert_eq!(order(&board, Lane::Ready), [2, 3]);
        board.apply(shift(3, Lane::Ready, Some(3))).unwrap();
        assert!(board.apply(shift(9, Lane::Ready, None)).is_err());
    }

    #[test]
    fn deleting_the_last_open_part_completes_the_parent_and_keeps_parts_of_a_deleted_one() {
        let mut board = board(&[("epic", Lane::Ready)]);
        board.claim().unwrap();
        let first = board.plan(1, draft("first"), "lead").unwrap();
        let second = board.plan(1, draft("second"), "lead").unwrap();
        board.claim().unwrap();
        board.finish(first).unwrap();
        board.apply(Change::Delete { item: second }).unwrap();
        assert_eq!(board.item(1).unwrap().lane, Lane::Review);
        board.apply(Change::Delete { item: 1 }).unwrap();
        assert_eq!(board.item(first).unwrap().parent, None);
        // Numbers are never used again.
        let (draft, lane) = (draft("new"), Lane::Backlog);
        board.apply(Change::Add { draft, lane }).unwrap();
        assert!(board.item(second + 1).is_ok());
    }

    #[test]
    fn a_board_without_a_team_or_that_was_stopped_has_no_work() {
        let mut board = board(&[("a", Lane::Ready)]);
        board.stop("no connection");
        assert!(!board.has_work());
        let activate = |on| Change::Activate { on, problem: None };
        board.apply(activate(true)).unwrap();
        assert!(board.has_work() && board.problem.is_none());
        board.apply(Change::Assign { team: None }).unwrap();
        assert!(!board.has_work());
        assert!(board.apply(activate(true)).is_err());
        let team = Some("web".to_string());
        board.apply(Change::Assign { team }).unwrap();
        assert!(board.has_work());
    }

    #[test]
    fn changes_have_the_form_the_app_sends() {
        let change: Change = serde_json::from_str(
            r#"{"kind": "add", "lane": "ready", "draft": {"kind": "user_story", "title": "x"}}"#,
        )
        .unwrap();
        let Change::Add { draft, lane } = change else {
            panic!("another change")
        };
        assert_eq!((draft.kind, lane), (Kind::UserStory, Lane::Ready));
        for kind in Kind::ALL {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.id());
        }
    }
}
