//! Who committed what and when, for the statistics view. Only times and people: the counting by
//! day, month or hour is done by whoever shows it.

use std::collections::HashMap;

use thundergit_core::search::fold;
use tokio_util::sync::CancellationToken;

use crate::error::GitError;
use crate::log::{self, LogQuery};
use crate::model::CommitRow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    /// As in their latest commit.
    pub name: String,
    pub email: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Index in `Stats::people`.
    pub person: usize,
    /// Seconds since 1970 (UTC).
    pub time: i64,
    /// Offset of the author's time zone, in seconds.
    pub offset: i32,
    pub merge: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub people: Vec<Person>,
    pub commits: Vec<Entry>,
}

/// Puts together the commits of the same person: the same email, or the same name with another
/// one (the work and the home computer).
#[derive(Default)]
struct People {
    list: Vec<Person>,
    by_email: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl People {
    fn of(&mut self, name: &str, email: &str) -> usize {
        let (email_key, name_key) = (email.to_lowercase(), fold(name));
        let known = self.by_email.get(&email_key);
        let known = known.or_else(|| self.by_name.get(&name_key)).copied();
        let person = known.unwrap_or_else(|| {
            self.list.push(Person {
                name: name.to_owned(),
                email: email.to_owned(),
            });
            self.list.len() - 1
        });
        if !email_key.is_empty() {
            self.by_email.entry(email_key).or_insert(person);
        }
        if !name_key.is_empty() {
            self.by_name.entry(name_key).or_insert(person);
        }
        person
    }
}

fn add(stats: &mut Vec<Entry>, people: &mut People, rows: &[CommitRow]) {
    stats.extend(rows.iter().map(|row| Entry {
        person: people.of(&row.author, &row.email),
        time: row.time,
        offset: row.offset,
        merge: row.parents.len() > 1,
    }));
}

/// Reads the whole history: every branch with `all`, or only the current one.
pub fn read(
    repo: &gix::Repository,
    all: bool,
    cancel: &CancellationToken,
) -> Result<Stats, GitError> {
    let query = LogQuery {
        all,
        remotes: all,
        ..LogQuery::default()
    };
    let mut commits = Vec::new();
    let mut people = People::default();
    log::walk(repo, &query, cancel, |page| {
        add(&mut commits, &mut people, &page.rows);
        true
    })?;
    Ok(Stats {
        people: people.list,
        commits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_with_two_emails_or_two_names_is_one() {
        let mut people = People::default();
        let ana = people.of("Ana Pérez", "ana@work.com");
        assert_eq!(people.of("ana perez", "ana@home.com"), ana);
        assert_eq!(people.of("aperez", "ANA@home.com"), ana);
        let other = people.of("Bea", "");
        assert_ne!(other, ana);
        assert_ne!(
            people.of("Carla", ""),
            other,
            "no email is not the same email"
        );
        assert_eq!(people.list.len(), 3);
        assert_eq!(people.list[ana].name, "Ana Pérez");
    }
}
