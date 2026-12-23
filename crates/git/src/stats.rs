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
/// one (the work and the home computer), or the same email with a slip in its domain.
#[derive(Default)]
struct People {
    list: Vec<Person>,
    by_email: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
    /// By what goes before the `@`: the domains seen with it.
    by_user: HashMap<String, Vec<(String, usize)>>,
}

/// Whether two domains are the same one with a letter wrong, missing, extra or swapped with the
/// next. Short ones are left out: `gmail.com` and `ymail.com` are not a slip.
fn slip(a: &str, b: &str) -> bool {
    let long = |d: &str| d.split('.').next().is_some_and(|n| n.chars().count() >= 6);
    if !long(a) || !long(b) {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let Some(i) = a.iter().zip(&b).position(|(x, y)| x != y) else {
        return b.len() - a.len() <= 1;
    };
    if a.len() == b.len() {
        let swapped = i + 1 < a.len() && a[i] == b[i + 1] && a[i + 1] == b[i];
        a[i + 1..] == b[i + 1..] || (swapped && a[i + 2..] == b[i + 2..])
    } else {
        a[i..] == b[i + 1..]
    }
}

impl People {
    fn of(&mut self, name: &str, email: &str) -> usize {
        let (email_key, name_key) = (email.to_lowercase(), fold(name));
        let known = self.by_email.get(&email_key);
        let known = known.or_else(|| self.by_name.get(&name_key)).copied();
        let (user, domain) = email_key.split_once('@').unwrap_or_default();
        let known = known.or_else(|| {
            let mut seen = self.by_user.get(user)?.iter();
            seen.find(|(d, _)| slip(d, domain)).map(|(_, p)| *p)
        });
        let person = known.unwrap_or_else(|| {
            self.list.push(Person {
                name: name.to_owned(),
                email: email.to_owned(),
            });
            self.list.len() - 1
        });
        if !user.is_empty() && !self.by_email.contains_key(&email_key) {
            let seen = self.by_user.entry(user.to_owned()).or_default();
            seen.push((domain.to_owned(), person));
        }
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

    #[test]
    fn a_slip_in_the_domain_is_the_same_person() {
        let mut people = People::default();
        let ana = people.of("Ana Pérez", "ana.perez@company.com");
        assert_eq!(people.of("ana.perez", "ana.perez@copmany.com"), ana);
        assert_eq!(people.of("ana", "ana.perez@compny.com"), ana);
        // Someone else there, or the same user at another place.
        assert_ne!(people.of("Bea", "bea@copmany.com"), ana);
        assert_ne!(people.of("A. P.", "ana.perez@factory.com"), ana);
        let one = people.of("One", "me@gmail.com");
        assert_ne!(people.of("Two", "me@ymail.com"), one);

        for (a, b, same) in [
            ("company.com", "copmany.com", true),
            ("company.com", "companyy.com", true),
            ("company.com", "company.co", true),
            ("company.com", "company.es", false),
            ("company.com", "comapyn.com", false),
        ] {
            assert_eq!((slip(a, b), slip(b, a)), (same, same), "{a} {b}");
        }
    }
}
