//! Per-task ceilings: steps, actions, wall time, money and input rate.

use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

use crate::policy::Limits;

/// Which ceiling was hit.
#[derive(Debug, Clone, PartialEq)]
pub enum Exhausted {
    Steps(u32),
    Actions(u32),
    Time(u64),
    Cost(f64),
}

impl fmt::Display for Exhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Exhausted::Steps(n) => write!(f, "step limit reached ({n} steps)"),
            Exhausted::Actions(n) => write!(f, "action limit reached ({n} actions)"),
            Exhausted::Time(s) => write!(f, "time limit reached ({s} s)"),
            Exhausted::Cost(c) => write!(f, "cost limit reached (${c:.2})"),
        }
    }
}

#[derive(Debug)]
pub struct Budget {
    limits: Limits,
    original: Limits,
    steps: u32,
    actions: u32,
    start: Instant,
    cost: f64,
    /// When the last actions were injected, for the per-minute ceiling.
    recent: VecDeque<Instant>,
}

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self {
            original: limits.clone(),
            limits,
            steps: 0,
            actions: 0,
            start: Instant::now(),
            cost: 0.0,
            recent: VecDeque::new(),
        }
    }

    pub fn steps(&self) -> u32 {
        self.steps
    }

    /// Inputs injected so far.
    pub fn actions(&self) -> u32 {
        self.actions
    }

    pub fn remaining_steps(&self) -> u32 {
        self.limits.max_steps.saturating_sub(self.steps)
    }

    pub fn max_steps(&self) -> u32 {
        self.limits.max_steps
    }

    pub fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    pub fn cost(&self) -> f64 {
        self.cost
    }

    pub fn add_step(&mut self) {
        self.steps += 1;
    }

    pub fn add_cost(&mut self, usd: f64) {
        self.cost += usd.max(0.0);
    }

    /// Raises every ceiling by half of the original, once the operator agrees.
    pub fn extend(&mut self) {
        self.limits.max_steps = self
            .limits
            .max_steps
            .saturating_add(self.original.max_steps.div_ceil(2));
        self.limits.max_actions = self
            .limits
            .max_actions
            .saturating_add(self.original.max_actions.div_ceil(2));
        self.limits.max_seconds = self
            .limits
            .max_seconds
            .saturating_add(self.original.max_seconds.div_ceil(2));
        if let (Some(cur), Some(orig)) = (self.limits.max_cost_usd, self.original.max_cost_usd) {
            self.limits.max_cost_usd = Some(cur + orig / 2.0);
        }
    }

    /// Adds to specific ceilings, as an operator may request mid-task.
    pub fn extend_by(&mut self, steps: u32, seconds: u64, cost: f64) {
        self.limits.max_steps = self.limits.max_steps.saturating_add(steps);
        self.limits.max_seconds = self.limits.max_seconds.saturating_add(seconds);
        if cost > 0.0 {
            self.limits.max_cost_usd = Some(self.limits.max_cost_usd.unwrap_or(0.0) + cost);
        }
    }

    pub fn exhausted(&self) -> Option<Exhausted> {
        if self.steps >= self.limits.max_steps {
            return Some(Exhausted::Steps(self.limits.max_steps));
        }
        if self.limits.max_actions > 0 && self.actions >= self.limits.max_actions {
            return Some(Exhausted::Actions(self.limits.max_actions));
        }
        if self.elapsed().as_secs() >= self.limits.max_seconds {
            return Some(Exhausted::Time(self.limits.max_seconds));
        }
        if let Some(cap) = self.limits.max_cost_usd
            && cap > 0.0
            && self.cost >= cap
        {
            return Some(Exhausted::Cost(cap));
        }
        None
    }

    /// How long to wait before the next action so the per-minute ceiling holds.
    pub fn action_wait(&self) -> Duration {
        if self.limits.max_actions_per_minute == 0 {
            return Duration::from_secs(3600);
        }
        let cutoff = Instant::now()
            .checked_sub(Duration::from_secs(60))
            .unwrap_or_else(Instant::now);
        let recent = self.recent.iter().filter(|t| **t > cutoff).count() as u32;
        if recent < self.limits.max_actions_per_minute {
            return Duration::ZERO;
        }
        let oldest = *self.recent.iter().find(|t| **t > cutoff).unwrap_or(&cutoff);
        Duration::from_secs(60).saturating_sub(oldest.elapsed())
    }

    pub fn record_action(&mut self) {
        self.actions += 1;
        let now = Instant::now();
        self.recent.push_back(now);
        let cutoff = now.checked_sub(Duration::from_secs(120)).unwrap_or(now);
        while self.recent.front().is_some_and(|t| *t < cutoff) {
            self.recent.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_first_ceiling_hit() {
        let mut b = Budget::new(Limits {
            max_steps: 2,
            max_actions: 3,
            max_seconds: 600,
            max_cost_usd: Some(1.0),
            max_actions_per_minute: 60,
        });
        assert!(b.exhausted().is_none());
        b.add_step();
        b.add_cost(1.5);
        assert_eq!(b.exhausted(), Some(Exhausted::Cost(1.0)));
        b.add_step();
        assert_eq!(b.exhausted(), Some(Exhausted::Steps(2)));
    }

    #[test]
    fn actions_have_a_ceiling_of_their_own() {
        let mut b = Budget::new(Limits {
            max_steps: 99,
            max_actions: 2,
            max_seconds: 600,
            max_cost_usd: None,
            max_actions_per_minute: 60,
        });
        for _ in 0..2 {
            assert!(b.exhausted().is_none());
            b.record_action();
        }
        assert_eq!(b.actions(), 2);
        assert_eq!(b.exhausted(), Some(Exhausted::Actions(2)));
        b.extend();
        assert!(
            b.exhausted().is_none(),
            "extending adds half of the ceiling"
        );
        b.record_action();
        assert_eq!(b.exhausted(), Some(Exhausted::Actions(3)));
        // Zero means no ceiling of this kind.
        let mut free = Budget::new(Limits {
            max_actions: 0,
            ..Limits::default()
        });
        for _ in 0..500 {
            free.record_action();
        }
        assert!(free.exhausted().is_none());
    }

    #[test]
    fn extension_adds_room() {
        let mut b = Budget::new(Limits {
            max_steps: 2,
            max_actions: 1,
            max_seconds: 600,
            max_cost_usd: Some(1.0),
            max_actions_per_minute: 60,
        });
        b.add_step();
        b.add_step();
        assert!(b.exhausted().is_some());
        b.extend();
        assert_eq!(b.max_steps(), 3);
        assert!(b.exhausted().is_none());
    }

    #[test]
    fn rate_limit_waits_when_the_window_is_full() {
        let mut b = Budget::new(Limits {
            max_steps: 99,
            max_actions: 0,
            max_seconds: 600,
            max_cost_usd: None,
            max_actions_per_minute: 3,
        });
        for _ in 0..3 {
            assert!(b.action_wait().is_zero());
            b.record_action();
        }
        assert!(b.action_wait() > Duration::from_secs(55));
    }

    #[test]
    fn unknown_cost_never_stops() {
        let mut b = Budget::new(Limits {
            max_steps: 99,
            max_actions: 0,
            max_seconds: 600,
            max_cost_usd: None,
            max_actions_per_minute: 60,
        });
        b.add_cost(1e9);
        assert!(b.exhausted().is_none());
    }
}
