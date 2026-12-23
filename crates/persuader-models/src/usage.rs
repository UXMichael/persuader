//! Tokens and estimated costs of requests to models, and the log of them.
//!
//! The agent writes one line per request, whatever happens to the sessions.
//! The app reads the log for its overview over days, models and projects. It is
//! in `usage/` of persuader's state directory, one file per month (UTC), e.g.
//! `2026-12.jsonl`. It names models and projects but holds nothing of the
//! conversations.

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Days, Months, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::Path;

/// The sum of some requests.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Usage {
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// The part of `prompt_tokens` the provider had in its cache.
    pub cached_tokens: u64,
    /// USD; `None` if no price is known.
    pub cost: Option<f64>,
    /// Requests that are missing in `cost`, because their price is not known.
    pub unpriced: u64,
    /// Requests with estimated tokens, because the server reported none.
    pub estimated: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.requests += other.requests;
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cached_tokens += other.cached_tokens;
        if let Some(cost) = other.cost {
            *self.cost.get_or_insert(0.0) += cost;
        }
        self.unpriced += other.unpriced;
        self.estimated += other.estimated;
    }
}

/// A line of the log: one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// ISO 8601 in UTC.
    pub time: String,
    /// The folder; for a worktree that of the main checkout.
    pub project: String,
    /// The stored session; `None` in the terminal.
    pub session: Option<String>,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    /// USD; `None` if the price is not known.
    pub cost: Option<f64>,
    /// The server did not report the tokens.
    #[serde(default)]
    pub estimated: bool,
}

impl Record {
    fn usage(&self) -> Usage {
        Usage {
            requests: 1,
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            cached_tokens: self.cached_tokens,
            cost: self.cost,
            unpriced: u64::from(self.cost.is_none()),
            estimated: u64::from(self.estimated),
        }
    }

    /// Adds it to the log in `dir`.
    pub fn append(&self, dir: &Path) -> Result<()> {
        let month = self.time.get(..7).context("invalid time")?;
        let path = dir.join(format!("{month}.jsonl"));
        let line = serde_json::to_string(self)?;
        let mut options = fs::OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        fs::create_dir_all(dir)
            .and_then(|()| options.open(&path))
            // In one piece: other sessions write to the same file.
            .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
            .with_context(|| format!("could not record the usage in {}", path.display()))
    }
}

/// The time an overview covers, up to today.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Period {
    /// Seven days.
    Week,
    /// Thirty days.
    Month,
    /// Twelve months, shown by month.
    Year,
}

impl Period {
    /// The first day of every bar of the chart.
    fn starts(self, today: NaiveDate) -> Vec<NaiveDate> {
        let days = |count: u64| {
            (0..count)
                .rev()
                .filter_map(|back| today.checked_sub_days(Days::new(back)))
                .collect()
        };
        match self {
            Self::Week => days(7),
            Self::Month => days(30),
            Self::Year => {
                let first = today.with_day(1).unwrap_or(today);
                (0..12)
                    .rev()
                    .filter_map(|back| first.checked_sub_months(Months::new(back)))
                    .collect()
            }
        }
    }
}

/// The usage of a model or project.
#[derive(Debug, PartialEq, Serialize)]
pub struct Share {
    pub name: String,
    pub usage: Usage,
}

/// The usage of a day or month.
#[derive(Debug, PartialEq, Serialize)]
pub struct Slot {
    /// Its first day, `YYYY-MM-DD`.
    pub start: String,
    pub usage: Usage,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub total: Usage,
    /// Without gaps, the oldest first.
    pub slots: Vec<Slot>,
    /// Most expensive first, then by tokens.
    pub models: Vec<Share>,
    pub projects: Vec<Share>,
    /// Lines that could not be read.
    pub damaged: usize,
}

/// Sums up the log in `dir`. Days are those of the time zone of `now`.
/// `project` leaves out the others, but not from the list of projects, so that
/// another one can be chosen.
pub fn overview<Zone: TimeZone>(
    dir: &Path,
    period: Period,
    project: Option<&str>,
    now: &DateTime<Zone>,
) -> Result<Overview> {
    let zone = now.timezone();
    let starts = period.starts(now.date_naive());
    let first = starts[0];
    let mut result = Overview {
        total: Usage::default(),
        slots: starts
            .iter()
            .map(|start| Slot {
                start: start.to_string(),
                usage: Usage::default(),
            })
            .collect(),
        models: Vec::new(),
        projects: Vec::new(),
        damaged: 0,
    };
    let (mut models, mut projects) = (HashMap::new(), HashMap::new());
    // A day here can begin on another one, and so in another month, in UTC.
    let oldest = first
        .pred_opt()
        .unwrap_or(first)
        .format("%Y-%m")
        .to_string();
    for path in files(dir)? {
        let month = path.file_stem().unwrap_or_default().to_string_lossy();
        if *month < *oldest {
            continue;
        }
        let file =
            fs::File::open(&path).with_context(|| format!("could not read {}", path.display()))?;
        for line in BufReader::new(file).split(b'\n') {
            let line = line.with_context(|| format!("could not read {}", path.display()))?;
            if line.trim_ascii().is_empty() {
                continue;
            }
            let record: Option<Record> = serde_json::from_slice(&line).ok();
            let Some((record, time)) = record.and_then(|record| {
                let time = DateTime::parse_from_rfc3339(&record.time).ok()?;
                Some((record, time.with_timezone(&Utc)))
            }) else {
                result.damaged += 1;
                continue;
            };
            let day = time.with_timezone(&zone).date_naive();
            // The first slot that starts after this day follows its own.
            let next = starts.partition_point(|start| *start <= day);
            let Some(slot) = next.checked_sub(1) else {
                continue;
            };
            let usage = record.usage();
            add(&mut projects, &record.project, &usage);
            if project.is_some_and(|project| project != record.project) {
                continue;
            }
            result.total.add(&usage);
            result.slots[slot].usage.add(&usage);
            add(&mut models, &record.model, &usage);
        }
    }
    result.models = shares(models);
    result.projects = shares(projects);
    Ok(result)
}

fn files(dir: &Path) -> Result<Vec<std::path::PathBuf>> {
    let entries = match fs::read_dir(dir) {
        // Nothing was asked yet.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("could not read {}", dir.display()))?,
    };
    Ok(entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect())
}

fn add(sums: &mut HashMap<String, Usage>, name: &str, usage: &Usage) {
    if let Some(sum) = sums.get_mut(name) {
        sum.add(usage);
    } else {
        sums.insert(name.to_string(), usage.clone());
    }
}

fn shares(sums: HashMap<String, Usage>) -> Vec<Share> {
    let mut shares: Vec<Share> = sums
        .into_iter()
        .map(|(name, usage)| Share { name, usage })
        .collect();
    shares.sort_by(|a, b| {
        let cost = |share: &Share| share.usage.cost.unwrap_or(0.0);
        let tokens = |share: &Share| share.usage.prompt_tokens + share.usage.completion_tokens;
        cost(b)
            .total_cmp(&cost(a))
            .then_with(|| tokens(b).cmp(&tokens(a)))
            .then_with(|| a.name.cmp(&b.name))
    });
    shares
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn record(time: &str, project: &str, model: &str, cost: Option<f64>) -> Record {
        Record {
            time: time.to_string(),
            project: project.to_string(),
            session: None,
            model: model.to_string(),
            prompt_tokens: 100,
            completion_tokens: 10,
            cached_tokens: 0,
            cost,
            estimated: cost.is_none(),
        }
    }

    #[test]
    fn requests_are_summed_up_by_local_day_model_and_project() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("usage");
        let now = DateTime::parse_from_rfc3339("2026-12-05T10:00:00+01:00").unwrap();
        let empty = overview(&dir, Period::Week, None, &now).unwrap();
        assert_eq!((empty.slots.len(), empty.total.requests), (7, 0));

        for record in [
            // Already the first day of the week here, in another month in UTC.
            record("2026-11-28T23:30:00Z", "/a", "cheap", Some(0.5)),
            record("2026-11-28T22:30:00Z", "/a", "cheap", Some(9.0)),
            record("2026-12-05T08:00:00Z", "/a", "local", None),
            record("2026-12-05T08:30:00Z", "/b", "dear", Some(2.0)),
        ] {
            record.append(&dir).unwrap();
        }
        let path = dir.join("2026-12.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{text}\n{{\"time\": \"20\n")).unwrap();

        let all = overview(&dir, Period::Week, None, &now).unwrap();
        assert_eq!(all.damaged, 1);
        assert_eq!(all.total.requests, 3);
        assert_eq!(all.total.cost, Some(2.5));
        assert_eq!((all.total.unpriced, all.total.estimated), (1, 1));
        assert_eq!(all.slots[0].start, "2026-11-29");
        assert_eq!(all.slots[0].usage.requests, 1);
        assert_eq!(all.slots[6].usage.requests, 2);
        let names = |shares: &[Share]| shares.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&all.models), ["dear", "cheap", "local"]);

        let one = overview(&dir, Period::Week, Some("/b"), &now).unwrap();
        assert_eq!(one.total.requests, 1);
        assert_eq!(names(&one.models), ["dear"]);
        assert_eq!(names(&one.projects), ["/b", "/a"]);
    }

    #[test]
    fn a_year_is_shown_by_month() {
        let temp = tempfile::tempdir().unwrap();
        for time in [
            "2025-12-31T23:59:59Z",
            "2026-01-01T00:00:00Z",
            "2026-12-31T12:00:00Z",
        ] {
            record(time, "/a", "m", Some(1.0))
                .append(temp.path())
                .unwrap();
        }
        let now = DateTime::parse_from_rfc3339("2026-12-31T20:00:00Z").unwrap();
        let now = now.with_timezone(&FixedOffset::east_opt(0).unwrap());
        let year = overview(temp.path(), Period::Year, None, &now).unwrap();
        assert_eq!(year.slots.len(), 12);
        assert_eq!(year.slots[0].start, "2026-01-01");
        let requests: Vec<u64> = year.slots.iter().map(|slot| slot.usage.requests).collect();
        assert_eq!(requests, [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let month = overview(temp.path(), Period::Month, None, &now).unwrap();
        assert_eq!((month.slots.len(), month.total.requests), (30, 1));
    }
}
