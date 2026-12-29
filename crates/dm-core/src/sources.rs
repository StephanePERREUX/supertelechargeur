//! The places one file is being fetched from: the address it was asked at
//! and its mirrors. Decides which one each connection uses.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::engine::backoff;

/// A source this many times slower than the best one is left alone.
const TOO_SLOW: f64 = 5.0;
/// How much better another source must look before a connection moves to it.
const WORTH_MOVING: f64 = 1.5;
/// Consecutive failures after which a mirror is given up.
const MIRROR_FAILURES: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceState {
    /// In use, or ready to be.
    Usable,
    /// It stopped answering, or refuses the file.
    Failed,
    /// What it holds is not the same file.
    Different,
}

/// A source of a running download, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    pub url: String,
    /// The address the download was asked at, rather than a mirror.
    pub origin: bool,
    pub state: SourceState,
    /// Connections using it now.
    pub connections: usize,
    /// Bytes it has provided since the download last started.
    pub downloaded: u64,
}

#[derive(Debug)]
struct Source {
    info: SourceInfo,
    /// Sent back as `If-Range`; each server has its own.
    validator: Option<String>,
    /// Bytes per second of one connection, once measured.
    speed: Option<f64>,
    failures: u32,
    resting_until: Option<Instant>,
}

impl Source {
    fn alive(&self) -> bool {
        self.info.state == SourceState::Usable
    }

    fn ready(&self, now: Instant) -> bool {
        self.alive() && self.resting_until.is_none_or(|until| until <= now)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Sources(Mutex<Vec<Source>>);

fn best_speed(sources: &[Source], now: Instant) -> f64 {
    let speeds = sources.iter().filter(|s| s.ready(now));
    let best = speeds.filter_map(|s| s.speed).fold(0.0, f64::max);
    if best > 0.0 { best } else { 1.0 }
}

/// The ready source where one more connection should do best, leaving out
/// `except` and those that are far too slow. Dividing by the connections
/// already there spreads them in proportion to the speeds. A source not
/// measured yet gets the benefit of the doubt.
fn best(sources: &[Source], except: Option<usize>, now: Instant) -> Option<(usize, f64)> {
    let top = best_speed(sources, now);
    sources
        .iter()
        .enumerate()
        .filter(|(index, source)| Some(*index) != except && source.ready(now))
        .map(|(index, source)| (index, source, source.speed.unwrap_or(top)))
        .filter(|(_, _, speed)| speed * TOO_SLOW >= top)
        .map(|(index, source, speed)| (index, speed / (source.info.connections + 1) as f64))
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
}

impl Sources {
    pub fn add(&self, url: &str, validator: Option<String>, origin: bool) {
        self.push(url, validator, origin, SourceState::Usable);
    }

    /// Records a source that cannot be used, so that people can see why.
    pub fn reject(&self, url: &str, origin: bool, state: SourceState) {
        self.push(url, None, origin, state);
    }

    fn push(&self, url: &str, validator: Option<String>, origin: bool, state: SourceState) {
        let mut sources = self.0.lock().unwrap();
        if sources.iter().any(|source| source.info.url == url) {
            return;
        }
        sources.push(Source {
            info: SourceInfo {
                url: url.to_owned(),
                origin,
                state,
                connections: 0,
                downloaded: 0,
            },
            validator,
            speed: None,
            failures: 0,
            resting_until: None,
        });
    }

    pub fn list(&self) -> Vec<SourceInfo> {
        let sources = self.0.lock().unwrap();
        sources.iter().map(|source| source.info.clone()).collect()
    }

    /// Whether a mirror provided some of the file.
    pub fn mirrored(&self) -> bool {
        let sources = self.0.lock().unwrap();
        sources
            .iter()
            .any(|s| !s.info.origin && s.info.downloaded > 0)
    }

    pub fn has_choice(&self) -> bool {
        self.0.lock().unwrap().iter().filter(|s| s.alive()).count() > 1
    }

    /// Chooses the source of a new connection and counts it there: call
    /// [`Self::release`] when it ends.
    pub fn pick(&self) -> usize {
        let mut sources = self.0.lock().unwrap();
        let index = best(&sources, None, Instant::now())
            .map(|(index, _)| index)
            // Everything is resting: the one that is up again soonest.
            .or_else(|| {
                let alive = sources.iter().enumerate().filter(|(_, s)| s.alive());
                alive
                    .min_by_key(|(_, s)| s.resting_until)
                    .map(|(index, _)| index)
            })
            .unwrap_or(0);
        sources[index].info.connections += 1;
        index
    }

    pub fn release(&self, index: usize) {
        self.0.lock().unwrap()[index].info.connections -= 1;
    }

    /// Address, validator, and whether it is the original address.
    pub fn get(&self, index: usize) -> (String, Option<String>, bool) {
        let source = &self.0.lock().unwrap()[index];
        (
            source.info.url.clone(),
            source.validator.clone(),
            source.info.origin,
        )
    }

    pub fn received(&self, index: usize, bytes: u64) {
        let source = &mut self.0.lock().unwrap()[index];
        source.info.downloaded += bytes;
        source.failures = 0;
        source.resting_until = None;
    }

    /// Records the speed one connection had lately, and tells whether it had
    /// better move to another source, where it is then already counted.
    pub fn measured(&self, index: usize, speed: f64, may_move: bool) -> Option<usize> {
        let mut sources = self.0.lock().unwrap();
        let source = &mut sources[index];
        let average = match source.speed {
            Some(before) => 0.7 * before + 0.3 * speed,
            None => speed,
        };
        source.speed = Some(average);
        let share = average / source.info.connections.max(1) as f64;
        if !may_move {
            return None;
        }
        let now = Instant::now();
        let (other, score) = best(&sources, Some(index), now)?;
        let too_slow = average * TOO_SLOW < best_speed(&sources, now);
        if !too_slow && score <= WORTH_MOVING * share {
            return None;
        }
        sources[other].info.connections += 1;
        Some(other)
    }

    /// Records a failure: for good, or one that waiting may cure. Returns
    /// whether another source can take over at once.
    pub fn failed(&self, index: usize, for_good: bool) -> bool {
        let mut sources = self.0.lock().unwrap();
        let now = Instant::now();
        let source = &mut sources[index];
        if for_good {
            source.info.state = SourceState::Failed;
        } else if source.ready(now) {
            // Connections cut by the same incident count as one failure.
            source.failures += 1;
            source.resting_until = Some(now + backoff(source.failures).max(Duration::from_secs(1)));
            if !source.info.origin && source.failures >= MIRROR_FAILURES {
                source.info.state = SourceState::Failed;
            }
        }
        sources.iter().any(|source| source.ready(now))
    }

    pub fn any_alive(&self) -> bool {
        self.0.lock().unwrap().iter().any(Source::alive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connections(sources: &Sources) -> Vec<usize> {
        sources.list().iter().map(|s| s.connections).collect()
    }

    #[test]
    fn connections_spread_in_proportion_to_speed() {
        let sources = Sources::default();
        sources.add("a", None, true);
        for _ in 0..8 {
            assert_eq!(sources.pick(), 0);
        }
        sources.measured(0, 100.0, false);
        // A mirror turns up: some connections move to it, not all.
        sources.add("b", None, false);
        while let Some(other) = sources.measured(0, 100.0, true) {
            sources.release(0);
            assert_eq!(other, 1);
        }
        assert_eq!(connections(&sources), [5, 3]);
        // And they do not come straight back.
        assert_eq!(sources.measured(1, 100.0, true), None);
    }

    #[test]
    fn a_slow_source_is_left_even_when_the_other_is_busy() {
        let sources = Sources::default();
        sources.add("slow", None, true);
        sources.add("fast", None, false);
        assert_eq!((sources.pick(), sources.pick()), (0, 1));
        sources.measured(1, 1000.0, true);
        assert_eq!(sources.measured(0, 10.0, true), Some(1));
        sources.release(0);
        assert_eq!(sources.pick(), 1, "the slow one is not chosen again");
    }

    #[test]
    fn failures_hand_over_to_another_source() {
        let sources = Sources::default();
        sources.add("a", None, true);
        assert!(!sources.failed(0, false), "nobody to take over");
        sources.add("b", None, false);
        assert!(sources.failed(0, false));
        assert_eq!(sources.pick(), 1);
        assert!(!sources.failed(1, true), "the other one is resting");
        assert!(sources.any_alive());
        assert_eq!(sources.pick(), 0);
        sources.failed(0, true);
        assert!(!sources.any_alive());
    }
}
