//! Bound retries to a single tab's existing connection task. Dropping this
//! future cancels both the current attempt and any remaining backoff.
use std::time::Duration;

const DELAYS: [u64; 11] = [1, 2, 4, 8, 12, 15, 15, 15, 15, 15, 15];

pub(super) async fn reconnect<T, F: Future<Output = anyhow::Result<T>>>(
    tab: usize,
    connect: impl FnMut() -> F,
) -> anyhow::Result<T> {
    // Stagger tabs after a shared outage; let the last in-flight connection
    // complete under its normal per-hop timeout.
    let jitter = Duration::from_millis((tab as u64).wrapping_mul(173) % 750);
    retry(DELAYS.map(Duration::from_secs), jitter, connect).await
}

async fn retry<T, F: Future<Output = anyhow::Result<T>>>(
    delays: [Duration; 11],
    jitter: Duration,
    mut connect: impl FnMut() -> F,
) -> anyhow::Result<T> {
    let started = tokio::time::Instant::now();
    for (i, delay) in delays.into_iter().enumerate() {
        tokio::time::sleep(delay + jitter).await;
        match connect().await {
            Err(err)
                if i + 1 < delays.len()
                    && started.elapsed() + delays[i + 1] + jitter <= Duration::from_secs(120)
                    && wqshell_ssh::is_transient_connection_error(&err) =>
            {
                continue;
            }
            result => return result,
        }
    }
    unreachable!("non-empty retry schedule")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn outage_can_outlast_three_attempts_but_authentication_stops_immediately() {
        let mut attempts = 0;
        let result = retry([Duration::ZERO; 11], Duration::ZERO, || {
            attempts += 1;
            let n = attempts;
            async move {
                if n < 5 {
                    return Err(std::io::Error::from(std::io::ErrorKind::NetworkUnreachable).into());
                }
                Ok(n)
            }
        })
        .await
        .unwrap();
        assert_eq!(result, 5);
        attempts = 0;
        let failure = retry([Duration::ZERO; 11], Duration::ZERO, || {
            attempts += 1;
            async { Err::<(), _>(anyhow::anyhow!("authentication failed")) }
        })
        .await;
        assert!(failure.is_err());
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn cancelling_sleep_does_not_start_a_connection() {
        let mut called = false;
        let result = tokio::time::timeout(
            Duration::from_millis(5),
            reconnect(1, || {
                called = true;
                async { Ok(()) }
            }),
        )
        .await;
        assert!(result.is_err() && !called);
    }
}
