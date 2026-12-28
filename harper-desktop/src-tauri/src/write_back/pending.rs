//! AX handles and input sources belong to the overlay event loop. Advance at
//! most one step per turn, even if the next step is already ready.
use super::{Editor, TextResult, replace::PictureInText};
use std::{
    cell::{Cell, RefCell},
    time::{Duration, Instant},
};

struct Pending {
    deadline: Instant,
    next: Instant,
    optional: bool,
    step: Box<dyn FnMut() -> TextResult<bool>>,
}

thread_local! {
    static WRITE: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static WRITTEN: Cell<bool> = const { Cell::new(false) };
}

/// Set it right before the first step that can change the text, and clear it only when that step
/// was undone in time.
pub fn mark_written(written: bool) {
    WRITTEN.set(written);
}

/// Whether the last scheduled write may have changed the text, also when it failed.
///
/// Of several edits in one write, only the last one counts: undoing it clears the mark although the
/// earlier edits are in the text. So do not use it for "Fix all".
pub fn may_have_written() -> bool {
    WRITTEN.get()
}

/// Why a write failed, as far as the user needs to know.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WriteFailure {
    /// Nothing was written, because the text has a picture or a file.
    PictureInText,
    /// See [`may_have_written`] for when this can be trusted.
    NotWritten,
    MayHaveWritten,
}

impl WriteFailure {
    pub fn of(error: &(dyn std::error::Error + 'static)) -> Self {
        if error.is::<PictureInText>() {
            Self::PictureInText
        } else if may_have_written() {
            Self::MayHaveWritten
        } else {
            Self::NotWritten
        }
    }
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
    schedule_step(deadline, false, step)
}

/// For a step after a confirmed write. It is dropped when it fails, times out or is paused,
/// because the write itself did not fail.
pub fn schedule_optional(
    deadline: Instant,
    step: impl FnMut() -> TextResult<bool> + 'static,
) -> TextResult<()> {
    schedule_step(deadline, true, step)
}

fn schedule_step(
    deadline: Instant,
    optional: bool,
    step: impl FnMut() -> TextResult<bool> + 'static,
) -> TextResult<()> {
    WRITE.with_borrow_mut(|slot| {
        if slot.is_some() {
            return Err("another edit is pending".into());
        }
        *slot = Some(Pending {
            deadline,
            next: Instant::now(),
            optional,
            step: Box::new(step),
        });
        Ok(())
    })
}

/// Returns whether the write will be tried. `false` while another one is not finished.
pub fn schedule_write<E: Editor>(
    target: E,
    write: impl FnOnce(&E) -> TextResult<()> + 'static,
) -> bool {
    let deadline = Instant::now() + Duration::from_millis(150);
    let mut activate = true;
    let mut write = Some(write);
    if let Err(error) = schedule(deadline, move || {
        target.check_guard()?;
        let _timeout = target.limit_wait()?;
        if !target.focus_ready(std::mem::take(&mut activate))? {
            return Ok(false);
        }
        target.check_guard()?;
        check_deadline(deadline)?;
        write.take().ok_or("edit already attempted")?(&target)?;
        Ok(true)
    }) {
        eprintln!("Unable to schedule suggestion: {error}");
        return false;
    }
    WRITTEN.set(false);
    true
}

pub fn next_write() -> Option<Instant> {
    WRITE.with_borrow(|slot| slot.as_ref().map(|p| p.next.min(p.deadline)))
}

pub fn poll_write(allowed: bool) -> TextResult<()> {
    let Some(pending) = WRITE.take() else {
        return Ok(());
    };
    let optional = pending.optional;
    let result = advance(pending, allowed);
    if optional && let Err(error) = result {
        eprintln!("Unable to finish after a suggestion: {error}");
        return Ok(());
    }
    result
}

fn advance(mut pending: Pending, allowed: bool) -> TextResult<()> {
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
