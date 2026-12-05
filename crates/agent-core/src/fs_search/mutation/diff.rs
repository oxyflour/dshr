//! Line alignment compatible with jsdiff 9.0.0's `structuredPatch`.
//! See `jsdiff-license.txt` for the upstream algorithm's license.

use std::collections::{HashMap, HashSet};
use std::io;
use std::rc::Rc;

use dshr_agent_core::Cancellation;
use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Keep,
    Add,
    Remove,
}

struct Run {
    kind: Kind,
    count: usize,
    previous: Option<Rc<Run>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        // Long changes can share tails. Release unshared chains iteratively.
        let mut tail = self.previous.take();
        while let Some(run) = tail.and_then(Rc::into_inner) {
            let mut run = run;
            tail = run.previous.take();
        }
    }
}

#[derive(Clone, Default)]
struct Path {
    old: isize,
    last: Option<Rc<Run>>,
}

impl Path {
    fn push(&mut self, kind: Kind, count: usize) {
        if count == 0 {
            return;
        }
        let previous = match &self.last {
            Some(last) if last.kind == kind => (last.previous.clone(), last.count + count),
            _ => (self.last.take(), count),
        };
        self.last = Some(Rc::new(Run {
            kind,
            count: previous.1,
            previous: previous.0,
        }));
    }

    fn extend(&mut self, k: isize, old: &[&str], new: &[&str]) -> usize {
        let at = self.old as usize;
        let next = (self.old - k) as usize;
        let common = old[at..]
            .iter()
            .zip(&new[next..])
            .take_while(|(a, b)| a == b)
            .count();
        self.old += common as isize;
        self.push(Kind::Keep, common);
        next + common
    }

    fn runs(self) -> Vec<(Kind, usize)> {
        let mut runs = Vec::new();
        let mut next = self.last.as_deref();
        while let Some(run) = next {
            runs.push((run.kind, run.count));
            next = run.previous.as_deref();
        }
        runs.reverse();
        runs
    }
}

fn align(
    old: &[&str],
    new: &[&str],
    cancel: &Cancellation,
    max_distance: usize,
) -> io::Result<Vec<(Kind, usize)>> {
    let mut origin = Path::default();
    let next = origin.extend(0, old, new);
    let old_end = old.len() as isize;
    if origin.old == old_end && next == new.len() {
        return Ok(origin.runs());
    }
    // Avoid walking a quadratic edit graph for a disjoint replacement.
    let remaining: HashSet<_> = old[origin.old as usize..].iter().copied().collect();
    if !new[next..].iter().any(|line| remaining.contains(line)) {
        origin.push(Kind::Remove, old.len() - origin.old as usize);
        origin.push(Kind::Add, new.len() - next);
        return Ok(origin.runs());
    }
    drop(remaining);

    let mut paths = HashMap::from([(0, origin)]);
    let mut low = -(new.len() as isize);
    let mut high = old_end;
    for distance in 1..=(old.len() + new.len()).min(max_distance) as isize {
        let start = low.max(-distance);
        // Start on a diagonal whose parity matches this edit distance.
        let mut k = start + (distance - start).rem_euclid(2);
        while k <= high.min(distance) {
            cancel.check()?;
            let remove = paths.remove(&(k - 1)).filter(|path| path.old < old_end);
            let add = paths.get(&(k + 1)).filter(|path| {
                let next = path.old - k;
                (1..=new.len() as isize).contains(&next)
            });
            if let Some(mut path) = match (remove, add) {
                (Some(mut remove), add) if add.is_none_or(|add| remove.old >= add.old) => {
                    remove.old += 1;
                    remove.push(Kind::Remove, 1);
                    Some(remove)
                }
                (_, Some(add)) => {
                    let mut add = add.clone();
                    add.push(Kind::Add, 1);
                    Some(add)
                }
                _ => None,
            } {
                let next = path.extend(k, old, new);
                if path.old == old_end && next == new.len() {
                    return Ok(path.runs());
                }
                if path.old == old_end {
                    high = high.min(k - 1);
                }
                if next == new.len() {
                    low = low.max(k + 1);
                }
                paths.insert(k, path);
            } else {
                paths.remove(&k);
            }
            k += 2;
        }
    }
    Err(io::Error::other("could not align file diff"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Hunk<'a> {
    path: &'a str,
    old_text: Option<String>,
    new_text: String,
}

pub(super) fn hunks<'a>(
    path: &'a str,
    before: &str,
    after: &str,
    cancel: &Cancellation,
) -> io::Result<Vec<Hunk<'a>>> {
    cancel.check()?;
    if before == after {
        return Ok(Vec::new());
    }
    let old: Vec<_> = before.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    let runs = align(&old, &new, cancel, usize::MAX)?;
    let mut output = Vec::new();
    let (mut a, mut b) = (0, 0);
    let mut first = None;
    for (index, &(kind, count)) in runs.iter().enumerate() {
        if kind != Kind::Keep {
            first.get_or_insert_with(|| {
                let context = runs
                    .get(index.wrapping_sub(1))
                    .filter(|run| run.0 == Kind::Keep)
                    .map_or(0, |run| run.1.min(3));
                (a - context, b - context)
            });
        } else if first.is_some() && (count > 6 || index == runs.len() - 1) {
            let (start_a, start_b) = first.take().expect("open diff hunk");
            let context = count.min(3);
            output.push(hunk(
                path,
                &old[start_a..a + context],
                &new[start_b..b + context],
            ));
        }
        a += if kind != Kind::Add { count } else { 0 };
        b += if kind != Kind::Remove { count } else { 0 };
    }
    if let Some((start_a, start_b)) = first {
        output.push(hunk(path, &old[start_a..a], &new[start_b..b]));
    }
    Ok(output)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDiffLine<'a> {
    Added(&'a str),
    Removed(&'a str),
    Context(&'a str),
    Gap,
}

/// Format tool-result text using the desktop client's three lines of context
/// and its whole-hunk replacement fallback beyond 256 line edits.
pub fn chat_file_diff<'a>(before: &'a str, after: &'a str) -> Vec<FileDiffLine<'a>> {
    fn lines(text: &str) -> Vec<&str> {
        if text.is_empty() {
            return Vec::new();
        }
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .collect()
    }
    let old = lines(before);
    let new = lines(after);
    let runs = align(&old, &new, &Cancellation::default(), 256)
        .unwrap_or_else(|_| vec![(Kind::Remove, old.len()), (Kind::Add, new.len())]);
    if runs.iter().all(|run| run.0 == Kind::Keep) {
        return Vec::new();
    }
    let mut output = Vec::new();
    let (mut before, mut after) = (0, 0);
    for (index, &(kind, count)) in runs.iter().enumerate() {
        match kind {
            Kind::Add => {
                output.extend(
                    new[after..after + count]
                        .iter()
                        .copied()
                        .map(FileDiffLine::Added),
                );
                after += count;
            }
            Kind::Remove => {
                output.extend(
                    old[before..before + count]
                        .iter()
                        .copied()
                        .map(FileDiffLine::Removed),
                );
                before += count;
            }
            Kind::Keep => {
                let leading = if index > 0 { count.min(3) } else { 0 };
                let trailing = if index + 1 < runs.len() {
                    (count - leading).min(3)
                } else {
                    0
                };
                output.extend(
                    new[after..after + leading]
                        .iter()
                        .copied()
                        .map(FileDiffLine::Context),
                );
                if leading > 0 && trailing > 0 && leading + trailing < count {
                    output.push(FileDiffLine::Gap);
                }
                output.extend(
                    new[after + count - trailing..after + count]
                        .iter()
                        .copied()
                        .map(FileDiffLine::Context),
                );
                before += count;
                after += count;
            }
        }
    }
    output
}

fn hunk<'a>(path: &'a str, old: &[&str], new: &[&str]) -> Hunk<'a> {
    fn join(lines: &[&str]) -> String {
        let mut text = lines.concat();
        if text.ends_with('\n') {
            text.pop();
        }
        text
    }
    Hunk {
        path,
        old_text: (!old.is_empty()).then(|| join(old)),
        new_text: join(new),
    }
}
