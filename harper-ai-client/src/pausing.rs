use crate::{ApiKey, KeyStore, Service, StoreError};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Stops reading the key of a service for a while after an error, because reading a locked or
/// denied keychain can show a system prompt every time. Share one instance between clients.
pub struct PausingKeyStore<K> {
    keys: K,
    pause: Duration,
    /// For each [`Service::account`].
    paused_until: Mutex<HashMap<String, Arc<Mutex<Option<Instant>>>>>,
}

impl<K> PausingKeyStore<K> {
    pub fn new(keys: K, pause: Duration) -> Self {
        Self {
            keys,
            pause,
            paused_until: Mutex::default(),
        }
    }
}

impl<K: KeyStore> KeyStore for PausingKeyStore<K> {
    fn read(&self, service: &Service) -> Result<Option<ApiKey>, StoreError> {
        // Holding the lock allows only one system prompt for each key. `AiClient` reads keys on a
        // blocking thread that finishes even when its request is aborted, so no error is missed.
        let paused_until = lock(&self.paused_until)
            .entry(service.account())
            .or_default()
            .clone();
        let mut paused_until = lock(&paused_until);
        if paused_until.is_some_and(|until| Instant::now() < until) {
            return Err(StoreError::Unavailable);
        }
        let result = self.keys.read(service);
        if matches!(result, Err(StoreError::Unavailable)) {
            *paused_until = Some(Instant::now() + self.pause);
        }
        result
    }

    fn write(&self, service: &Service, key: &ApiKey) -> Result<(), StoreError> {
        self.keys.write(service, key)
    }

    fn delete(&self, service: &Service) -> Result<(), StoreError> {
        self.keys.delete(service)
    }

    fn read_again(&self) {
        for paused_until in lock(&self.paused_until).values() {
            // It is locked while a system prompt is open, and this must not wait for the user.
            if let Ok(mut paused_until) = paused_until.try_lock() {
                *paused_until = None;
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Provider;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeKeys {
        reads: AtomicUsize,
        fails: bool,
    }

    impl KeyStore for FakeKeys {
        fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if self.fails {
                Err(StoreError::Unavailable)
            } else {
                Ok(None)
            }
        }
        fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
            unreachable!()
        }
        fn delete(&self, _: &Service) -> Result<(), StoreError> {
            unreachable!()
        }
    }

    #[test]
    fn an_error_pauses_reads_but_a_missing_key_does_not() {
        let service = Service::new(Provider::Anthropic, "https://ai.example.com").unwrap();
        let minute = Duration::from_secs(60);
        for (fails, pause, expected_reads) in [
            (false, minute, 2),
            (true, minute, 1),
            (true, Duration::ZERO, 2),
        ] {
            let reads = AtomicUsize::new(0);
            let keys = PausingKeyStore::new(FakeKeys { reads, fails }, pause);
            for _ in 0..2 {
                assert_eq!(keys.read(&service).is_err(), fails);
            }
            assert_eq!(keys.keys.reads.load(Ordering::SeqCst), expected_reads);
            let other = Service::new(Provider::Anthropic, "https://other.example.com").unwrap();
            let _ = keys.read(&other);
            assert_eq!(keys.keys.reads.load(Ordering::SeqCst), expected_reads + 1);
            keys.read_again();
            let _ = keys.read(&service);
            assert_eq!(keys.keys.reads.load(Ordering::SeqCst), expected_reads + 2);
        }
    }
}
