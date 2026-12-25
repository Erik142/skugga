//! A prune that is interrupted or cancelled at any point (repository-maintenance FR-21).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use imgtool_repo::Error;
use imgtool_repo::cancel::CancelToken;

use common::everything::Everything;
use common::fault_storage::{Loss, NameLoss};
use common::hooked::open_hooked;
use common::pruned::prune;
use common::verified::open_logged;

/// Each test takes one of so many cases, so that they run at the same time.
const PARTS: usize = 3;

/// Stops the storage after `n` operations of a prune, and takes away what is not durable. Returns
/// the number of operations.
fn interrupt(scenario: &Everything, n: usize, loss: Option<NameLoss>) -> usize {
    let case = format!("stopped after {n}, {loss:?}");
    let dir = scenario.copy();
    let (repository, faults) = open_logged(dir.path());
    let opened = faults.log().len();
    faults.stop_after(opened.saturating_add(n));
    let result = prune(&repository);
    let is_expected = matches!(result, Ok(_) | Err(Error::Storage { .. }));
    assert!(is_expected, "{case}: {result:?}");
    let operations = faults.log().len() - opened;
    if let Some(loss) = loss {
        faults.lose_names(loss);
        faults.lose_unflushed(Loss::Drop);
    }

    scenario.check(dir.path(), &case);
    scenario.check_repeated(dir.path(), &case);
    operations
}

/// Stops after every `n` from 0 to N that belongs to the part.
fn interrupt_everywhere(loss: Option<NameLoss>, part: usize) {
    let scenario = Everything::new();
    let total = interrupt(&scenario, usize::MAX, loss);
    println!("N = {total}, {loss:?}, part {part} of {PARTS}");
    for n in (part..=total).step_by(PARTS) {
        assert_eq!(interrupt(&scenario, n, loss), n);
    }
}

/// `prune_crash_at_every_step_keeps_backups`, divided by what is lost and by the point.
mod prune_crash_at_every_step_keeps_backups {
    use super::*;

    #[test]
    fn without_loss_0() {
        interrupt_everywhere(None, 0);
    }

    #[test]
    fn without_loss_1() {
        interrupt_everywhere(None, 1);
    }

    #[test]
    fn without_loss_2() {
        interrupt_everywhere(None, 2);
    }

    #[test]
    fn with_loss_of_everything_0() {
        interrupt_everywhere(Some(NameLoss::All), 0);
    }

    #[test]
    fn with_loss_of_everything_1() {
        interrupt_everywhere(Some(NameLoss::All), 1);
    }

    #[test]
    fn with_loss_of_everything_2() {
        interrupt_everywhere(Some(NameLoss::All), 2);
    }

    #[test]
    fn with_loss_of_publications_0() {
        interrupt_everywhere(Some(NameLoss::Publications), 0);
    }

    #[test]
    fn with_loss_of_publications_1() {
        interrupt_everywhere(Some(NameLoss::Publications), 1);
    }

    #[test]
    fn with_loss_of_publications_2() {
        interrupt_everywhere(Some(NameLoss::Publications), 2);
    }
}

/// Cancels before call `cancel_at` of the storage. Returns the number of calls and whether the
/// prune was cancelled.
fn prune_cancelled(scenario: &Everything, cancel_at: usize) -> (usize, bool) {
    let dir = scenario.copy();
    let calls = Arc::new(AtomicUsize::new(0));
    let cancel = CancelToken::default();
    let (counter, token) = (Arc::clone(&calls), cancel.clone());
    let repository = open_hooked(dir.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == cancel_at {
            token.cancel();
        }
    });
    let result = repository.prune(&cancel);
    let is_expected = matches!(result, Ok(_) | Err(Error::Cancelled));
    assert!(is_expected, "{cancel_at}: {result:?}");
    let case = format!("cancelled at {cancel_at}");
    scenario.check(dir.path(), &case);
    scenario.check_repeated(dir.path(), &case);
    (calls.load(Ordering::Relaxed), result.is_err())
}

#[test]
fn cancelled_prune_keeps_backups() {
    let scenario = Everything::new();
    let (calls, is_cancelled) = prune_cancelled(&scenario, usize::MAX);
    assert!(!is_cancelled);
    let run = |cancel_at| prune_cancelled(&scenario, cancel_at).1;
    let cancelled = (0..calls).filter(|&cancel_at| run(cancel_at)).count();
    println!("cancelled in {cancelled} of {calls} cases");
    // Only a cancel after the last record was copied has no effect.
    assert!(cancelled > calls / 2 && cancelled < calls);
}
