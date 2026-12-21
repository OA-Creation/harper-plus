//! AX handles and input sources belong to the overlay event loop. Advance at
//! most one step per turn, even if the next step is already ready.
use super::{TextResult, TextTarget, write_guard::focus_ready};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

struct Pending {
    deadline: Instant,
    next: Instant,
    step: Box<dyn FnMut() -> TextResult<bool>>,
}

thread_local! {
    static WRITE: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub fn check_deadline(deadline: Instant) -> TextResult<()> {
    if Instant::now() >= deadline {
        return Err("editor response timed out".into());
    }
    Ok(())
}

pub fn schedule(
    deadline: Instant,
    step: impl FnMut() -> TextResult<bool> + 'static,
) -> TextResult<()> {
    WRITE.with_borrow_mut(|slot| {
        if slot.is_some() {
            return Err("another edit is pending".into());
        }
        *slot = Some(Pending {
            deadline,
            next: Instant::now(),
            step: Box::new(step),
        });
        Ok(())
    })
}

pub fn schedule_write(
    target: TextTarget,
    write: impl FnOnce(&TextTarget) -> TextResult<()> + 'static,
) {
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut activate = true;
    let mut write = Some(write);
    if let Err(error) = schedule(deadline, move || {
        target.guard.check()?;
        if !focus_ready(&target, std::mem::take(&mut activate))? {
            return Ok(false);
        }
        target.guard.check()?;
        check_deadline(deadline)?;
        let _timeout = super::write_guard::limit_wait(&target.element)?;
        write.take().ok_or("edit already attempted")?(&target)?;
        Ok(true)
    }) {
        eprintln!("Unable to schedule suggestion: {error}");
    }
}

pub fn next_write() -> Option<Instant> {
    WRITE.with_borrow(|slot| slot.as_ref().map(|p| p.next.min(p.deadline)))
}

pub fn poll_write(allowed: bool) -> TextResult<()> {
    let Some(mut pending) = WRITE.take() else {
        return Ok(());
    };
    if !allowed {
        return Err("checking paused".into());
    }
    check_deadline(pending.deadline)?;
    if Instant::now() >= pending.next {
        if (pending.step)()? {
            return Ok(());
        }
        pending.next = Instant::now() + Duration::from_millis(10);
    }
    WRITE.set(Some(pending));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn slow_selection_returns_to_event_loop_and_can_be_cancelled() {
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        schedule(Instant::now() + Duration::from_secs(1), move || {
            count.set(count.get() + 1);
            Ok(false)
        })
        .unwrap();
        assert_eq!(calls.get(), 0);
        poll_write(true).unwrap();
        assert_eq!(calls.get(), 1);
        assert!(poll_write(false).is_err());
        poll_write(true).unwrap();
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn late_readback_and_changed_snapshot_stop_without_retry() {
        schedule(Instant::now(), || panic!()).unwrap();
        assert!(poll_write(true).is_err());
        schedule(Instant::now() + Duration::from_secs(1), || {
            super::super::selection::check_snapshot("old", "edited")?;
            Ok(true)
        })
        .unwrap();
        assert!(poll_write(true).is_err());
        poll_write(true).unwrap();
    }

    #[test]
    fn follow_up_waits_for_another_turn() {
        let deadline = Instant::now() + Duration::from_secs(1);
        schedule(deadline, move || {
            schedule(deadline, || Err("next step".into()))?;
            Ok(true)
        })
        .unwrap();
        poll_write(true).unwrap();
        assert!(poll_write(true).is_err());
        poll_write(true).unwrap();
    }
}
