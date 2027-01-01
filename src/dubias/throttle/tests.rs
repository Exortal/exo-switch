use super::*;

fn control(cap: u8, rpm: u16) -> Control {
    let entry: ProviderEntry = serde_json::from_value(json!({
        "name":"Fixture", "base_url":"https://fixture.invalid/v1", "keys":["fixture-only"]
    }))
    .unwrap();
    Control::new(
        &uuid::Uuid::new_v4().to_string(),
        &entry,
        AuditPlan {
            concurrency: cap,
            rpm,
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn dynamic_starts_small_and_learns_without_leaking_permits() {
    let c = control(0, 0);
    let (_tx, stop) = watch::channel(0);
    assert_eq!(c.report().effective, 1);
    let first = c.acquire(&stop).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(10), c.acquire(&stop))
            .await
            .is_err()
    );
    first.success();
    drop(first);
    let second = c.acquire(&stop).await.unwrap();
    second.success();
    drop(second);
    assert_eq!(c.report().effective, 2);
    let a = c.acquire(&stop).await.unwrap();
    let b = c.acquire(&stop).await.unwrap();
    assert_eq!(c.report().peak, 2);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), c.acquire(&stop))
            .await
            .is_err()
    );
    drop((a, b));
    assert_eq!(c.0.gate.inner.lock().unwrap().active, 0);
}

#[tokio::test]
async fn fixed_caps_share_a_provider_but_never_exceed_the_smallest_active_cap() {
    let c = control(4, 0);
    let (_tx, stop) = watch::channel(0);
    let mut permits = Vec::new();
    for _ in 0..4 {
        permits.push(c.acquire(&stop).await.unwrap());
    }
    for p in &permits {
        p.success();
    }
    assert_eq!(c.report().effective, 4);
    assert!(
        tokio::time::timeout(Duration::from_millis(10), c.acquire(&stop))
            .await
            .is_err()
    );
    drop(permits);
    let entry: ProviderEntry = serde_json::from_value(json!({
        "name":"Fixture", "base_url":"https://fixture.invalid/v1","keys":["fixture-only"]
    }))
    .unwrap();
    let pid = uuid::Uuid::new_v4().to_string();
    let wide = Control::new(
        &pid,
        &entry,
        AuditPlan {
            concurrency: 8,
            ..Default::default()
        },
    );
    let narrow = Control::new(
        &pid,
        &entry,
        AuditPlan {
            concurrency: 1,
            ..Default::default()
        },
    );
    assert!(Arc::ptr_eq(&wide.0.gate, &narrow.0.gate));
    assert_eq!(wide.report().effective, 1);
    let other = Control::new("other", &entry, AuditPlan::default());
    assert!(!Arc::ptr_eq(&wide.0.gate, &other.0.gate));
    let changed: ProviderEntry = serde_json::from_value(json!({
        "name":"Fixture", "base_url":"https://fixture.invalid/v1","keys":["different-fixture-only"]
    }))
    .unwrap();
    let changed = Control::new(&pid, &changed, AuditPlan::default());
    assert!(!Arc::ptr_eq(&wide.0.gate, &changed.0.gate));
}

#[tokio::test]
async fn backoff_halves_fixed_caps_and_old_successes_cannot_undo_it() {
    let c = control(8, 0);
    let (_tx, stop) = watch::channel(0);
    let old = c.acquire(&stop).await.unwrap();
    assert!(c.retry(
        Rejection {
            code: 429,
            delay: Some(Duration::ZERO)
        },
        0
    ));
    assert_eq!(c.report().effective, 4);
    for _ in 0..10 {
        old.success();
    }
    assert_eq!(c.report().effective, 4);
    drop(old);
    for _ in 0..4 {
        let fresh = c.acquire(&stop).await.unwrap();
        fresh.success();
    }
    assert_eq!(c.report().effective, 5);
    assert_eq!(c.report().retries, 1);
}

#[tokio::test]
async fn reset_headers_do_not_hide_rejections_and_a_batch_has_a_shared_retry_limit() {
    let c = control(8, 0);
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining-requests", "0".parse().unwrap());
    headers.insert("x-ratelimit-reset-requests", "1s".parse().unwrap());
    c.headers(&headers);
    let rejection = Rejection {
        code: 429,
        delay: Some(Duration::ZERO),
    };
    assert!(c.retry(rejection, 0));
    assert_eq!(
        c.report().effective,
        4,
        "the reset cooldown is not a rejection window"
    );
    for expected in [2, 1] {
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            c.retry(rejection, 0),
            "each queued request has a fresh local attempt count"
        );
        assert_eq!(c.report().effective, expected);
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !c.retry(rejection, 0),
        "the fourth window stops the shared batch"
    );
    let (_tx, stop) = watch::channel(0);
    assert!(matches!(c.acquire(&stop).await, Err(Waiting::Deferred)));
    assert_eq!(c.report().requests, 0);
}

#[tokio::test]
async fn waits_are_cancelable_and_long_delays_stop_without_early_retries() {
    let c = control(2, 0);
    let (tx, stop) = watch::channel(0);
    assert!(c.retry(
        Rejection {
            code: 429,
            delay: Some(Duration::from_secs(60))
        },
        0
    ));
    let wait = c.acquire(&stop);
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        tx.send_modify(|n| *n += 1);
    };
    let (result, _) = tokio::join!(wait, cancel);
    assert!(matches!(result, Err(Waiting::Stopped)));
    assert_eq!(c.report().requests, 0);
    let c = control(2, 0);
    let (_tx, stop) = watch::channel(0);
    assert!(!c.retry(
        Rejection {
            code: 429,
            delay: Some(Duration::from_secs(u64::MAX))
        },
        0
    ));
    assert!(matches!(c.acquire(&stop).await, Err(Waiting::Deferred)));
    assert_eq!(c.report().requests, 0);
    let c = control(2, 0);
    assert!(!c.retry(
        Rejection {
            code: 429,
            delay: Some(Duration::ZERO)
        },
        RETRIES
    ));
    assert!(matches!(c.acquire(&stop).await, Err(Waiting::Deferred)));
}

#[tokio::test]
async fn rpm_and_depleted_request_windows_space_starts() {
    let c = control(8, 1200); // One start every 50 ms, independent of concurrency.
    let (_tx, stop) = watch::channel(0);
    let began = Clock::now();
    for _ in 0..3 {
        drop(c.acquire(&stop).await.unwrap());
    }
    assert!(began.elapsed() >= Duration::from_millis(100));
    let c = control(8, 0);
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining-requests", "0".parse().unwrap());
    headers.insert("x-ratelimit-reset-requests", "25ms".parse().unwrap());
    c.headers(&headers);
    let began = Clock::now();
    drop(c.acquire(&stop).await.unwrap());
    assert!(began.elapsed() >= Duration::from_millis(20));
}

#[test]
fn retry_headers_are_bounded_and_billing_or_auth_failures_are_not_replayed() {
    assert_eq!(
        Pace {
            one_by_one: true,
            audit: AuditPlan {
                concurrency: 8,
                ..Default::default()
            },
            ..Default::default()
        }
        .plan()
        .concurrency,
        1
    );
    let mut h = HeaderMap::new();
    h.insert("retry-after", "12".parse().unwrap());
    assert_eq!(
        rejection(429, &h, "secret not retained").unwrap().delay,
        Some(Duration::from_secs(12))
    );
    assert!(rejection(503, &h, "busy").is_some());
    assert!(rejection(401, &h, "bad credential").is_none());
    assert!(rejection(403, &h, "access denied").is_none());
    assert!(rejection(400, &h, "concurrency limit exceeded").is_some());
    assert!(rejection(429, &h, "insufficient_quota").is_none());
    assert!(rejection(429, &h, "credit balance too low").is_none());
    h.remove("retry-after");
    h.insert("x-ratelimit-remaining-requests", "0".parse().unwrap());
    h.insert("x-ratelimit-reset-requests", "2m5s".parse().unwrap());
    assert_eq!(
        rejection(429, &h, "rate limit").unwrap().delay,
        Some(Duration::from_secs(125))
    );
    assert!(rejection(503, &h, "generic server failure").is_none());
    h.insert("retry-after", "1".parse().unwrap());
    assert_eq!(
        rejection(429, &h, "rate limit").unwrap().delay,
        Some(Duration::from_secs(1))
    );
    h.clear();
    h.insert(
        "anthropic-ratelimit-requests-remaining",
        "0".parse().unwrap(),
    );
    h.insert(
        "anthropic-ratelimit-requests-reset",
        (Utc::now() + chrono::Duration::seconds(20))
            .to_rfc3339()
            .parse()
            .unwrap(),
    );
    assert!(rejection(429, &h, "rate limit")
        .unwrap()
        .delay
        .is_some_and(|d| d > Duration::from_secs(18) && d <= Duration::from_secs(20)));
    h.clear();
    h.insert(
        "retry-after",
        (Utc::now() + chrono::Duration::seconds(10))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string()
            .parse()
            .unwrap(),
    );
    assert!(retry_after(&h).unwrap() <= Duration::from_secs(10));
    for bad in ["-1", "NaN", "tomorrow", "0.25"] {
        h.insert("retry-after", bad.parse().unwrap());
        assert_eq!(retry_after(&h), None);
    }
    assert_eq!(reset_duration("1m2.5s"), Some(Duration::from_millis(62500)));
    assert_eq!(reset_duration("25ms"), Some(Duration::from_millis(25)));
    assert_eq!(reset_duration("1h"), Some(Duration::from_secs(3600)));
    for bad in ["NaN", "1e300s", "-2s", "1second", "123"] {
        assert_eq!(reset_duration(bad), None);
    }
}
