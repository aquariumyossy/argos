//! Sequential routine queue. At most one id is running; duplicates are dropped.

use std::collections::VecDeque;

#[derive(Debug, Default)]
pub struct RoutineQueue {
    pending: VecDeque<String>,
    running: Option<String>,
}

impl RoutineQueue {
    pub fn enqueue(&mut self, id: &str) -> bool {
        let id = id.trim();
        if id.is_empty() {
            return false;
        }
        if self.running.as_deref() == Some(id) {
            return false;
        }
        if self.pending.iter().any(|queued| queued == id) {
            return false;
        }
        self.pending.push_back(id.to_string());
        true
    }

    /// Take the next id only when nothing is running.
    pub fn start_next(&mut self) -> Option<String> {
        if self.running.is_some() {
            return None;
        }
        let id = self.pending.pop_front()?;
        self.running = Some(id.clone());
        Some(id)
    }

    pub fn finish(&mut self, id: &str) {
        if self.running.as_deref() == Some(id) {
            self.running = None;
        }
    }

    pub fn running_id(&self) -> Option<&str> {
        self.running.as_deref()
    }

    pub fn queued_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_idle(&self) -> bool {
        self.running.is_none() && self.pending.is_empty()
    }

    /// Drop a queued id. A run already in progress stays marked running until `finish`.
    pub fn remove(&mut self, id: &str) {
        self.pending.retain(|queued| queued != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_one_at_a_time_and_drops_duplicates() {
        let mut queue = RoutineQueue::default();
        assert!(queue.enqueue("a"));
        assert!(queue.enqueue("b"));
        assert!(!queue.enqueue("a"));
        assert_eq!(queue.start_next().as_deref(), Some("a"));
        assert!(queue.start_next().is_none());
        assert!(!queue.enqueue("a"));
        queue.finish("a");
        assert_eq!(queue.start_next().as_deref(), Some("b"));
        queue.finish("b");
        assert!(queue.is_idle());
    }

    #[test]
    fn remove_drops_queued_ids_and_leaves_the_running_slot() {
        let mut queue = RoutineQueue::default();
        queue.enqueue("a");
        queue.enqueue("b");
        queue.start_next();
        queue.remove("a");
        assert_eq!(queue.running_id(), Some("a"));
        assert!(queue.start_next().is_none());
        queue.finish("a");
        assert_eq!(queue.start_next().as_deref(), Some("b"));
        queue.remove("b");
        assert_eq!(queue.running_id(), Some("b"));
        queue.finish("b");
        assert!(queue.is_idle());
    }
}
