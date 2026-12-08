//! How a strategy's actions are turned into commands: in what order they go
//! out, and how risk rejections are counted.

use strategy::Action;

/// Reorders a batch so every `Cancel` goes out before any `Place`, keeping
/// the strategy's order within each kind.
///
/// With fixed latency, commands reach the exchange in the order they are sent.
/// A strategy that requotes side by side (bid cancel+place, then ask
/// cancel+place) after a large mid jump can send a new bid that crosses its
/// own stale ask before that ask's cancel arrives. Self-trade prevention would
/// then expire the new bid. Sending cancels first avoids that race.
pub(crate) fn cancels_first(actions: Vec<Action>) -> Vec<Action> {
    let (mut cancels, places): (Vec<Action>, Vec<Action>) = actions
        .into_iter()
        .partition(|a| matches!(a, Action::Cancel(_)));
    cancels.extend(places);
    cancels
}

/// Counts risk rejections as distinct blocked decisions.
///
/// A strategy usually re-proposes the same order on every event while the
/// block lasts (for example while a cancel-pending order still counts toward
/// the position limit). Counting every retry would report thousands of
/// rejections for a handful of decisions. An action is counted when it is
/// rejected and was not also rejected in the previous update.
#[derive(Debug, Default)]
pub(crate) struct RejectionCounter {
    previous: Vec<Action>,
    current: Vec<Action>,
    count: u64,
}

impl RejectionCounter {
    /// Records that risk rejected `action` in the current update.
    pub(crate) fn reject(&mut self, action: &Action) {
        if !self.previous.contains(action) {
            self.count += 1;
        }
        self.current.push(action.clone());
    }

    /// Closes the current update; its rejections become the "previous" set.
    pub(crate) fn end_update(&mut self) {
        self.previous = std::mem::take(&mut self.current);
    }

    /// Distinct blocked decisions so far.
    pub(crate) fn count(&self) -> u64 {
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{BOT, OrderId, Price, Qty, Side};

    fn id(seq: u64) -> OrderId {
        OrderId { trader: BOT, seq }
    }

    fn place(side: Side, price: i64) -> Action {
        Action::Place {
            side,
            price: Price(price),
            qty: Qty(100),
        }
    }

    /// A requote after a large mid jump: the new bid (300) is above the old
    /// ask (250). If `Place(bid 300)` reached the exchange before
    /// `Cancel(ask)`, it would match the bot's own ask and self-trade
    /// prevention would expire it.
    #[test]
    fn cancels_go_out_before_places() {
        let batch = vec![
            Action::Cancel(id(1)),
            place(Side::Buy, 300),
            Action::Cancel(id(2)),
            place(Side::Sell, 400),
        ];
        assert_eq!(
            cancels_first(batch),
            vec![
                Action::Cancel(id(1)),
                Action::Cancel(id(2)),
                place(Side::Buy, 300),
                place(Side::Sell, 400),
            ]
        );
    }

    #[test]
    fn cancels_first_keeps_order_within_each_kind() {
        let batch = vec![
            place(Side::Sell, 400),
            Action::Cancel(id(5)),
            place(Side::Buy, 300),
            Action::Cancel(id(3)),
        ];
        assert_eq!(
            cancels_first(batch),
            vec![
                Action::Cancel(id(5)),
                Action::Cancel(id(3)),
                place(Side::Sell, 400),
                place(Side::Buy, 300),
            ]
        );
    }

    /// The strategy re-proposes the same blocked order on every event until
    /// the situation changes. That is one blocked decision, not many.
    #[test]
    fn repeated_rejection_of_same_action_counts_once() {
        let mut r = RejectionCounter::default();
        for _ in 0..5 {
            r.reject(&place(Side::Buy, 300));
            r.end_update();
        }
        assert_eq!(r.count(), 1);
    }

    #[test]
    fn different_action_counts_again() {
        let mut r = RejectionCounter::default();
        r.reject(&place(Side::Buy, 300));
        r.end_update();
        r.reject(&place(Side::Buy, 299));
        r.end_update();
        r.reject(&place(Side::Sell, 400));
        r.end_update();
        assert_eq!(r.count(), 3);
    }

    /// If an update passes without the rejection, the block was lifted; the
    /// same action being blocked later is a new decision.
    #[test]
    fn rejection_after_a_gap_counts_again() {
        let mut r = RejectionCounter::default();
        r.reject(&place(Side::Buy, 300));
        r.end_update();
        r.end_update();
        r.reject(&place(Side::Buy, 300));
        r.end_update();
        assert_eq!(r.count(), 2);
    }

    #[test]
    fn two_rejections_in_one_update_count_twice() {
        let mut r = RejectionCounter::default();
        r.reject(&place(Side::Buy, 300));
        r.reject(&place(Side::Sell, 400));
        r.end_update();
        assert_eq!(r.count(), 2);
    }
}
