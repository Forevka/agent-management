//! A check against the real Google Calendar, run by hand: `GCAL_LIVE_TOKEN=<authorized_user
//! JSON file> cargo test -p fleet-orchestrator --test gcal_live -- --nocapture`. Skipped without it,
//! so CI never calls Google.
//!
//! It reads the calendar list and the primary calendar's next week, then creates one event an hour
//! long a week from now (no guests, nobody told), renames it with the etag it was given, shows that
//! a stale etag is refused, and deletes it. Nothing is printed of the credential or of the owner's
//! own events but counts.

use std::sync::Arc;

use chrono::{Duration, Utc};
use fleet_feeds::{GoogleCredentials, google::GoogleAuth};
use fleet_orchestrator::gcal::{self, EventQuery, Failure, Google, Listed, Notify, Wall};
use serde_json::json;

#[tokio::test]
async fn the_real_calendar_reads_and_takes_a_round_trip() {
    let Ok(file) = std::env::var("GCAL_LIVE_TOKEN") else {
        eprintln!("skipped: GCAL_LIVE_TOKEN not set");
        return;
    };
    let creds = GoogleCredentials::from_json(&std::fs::read_to_string(file).unwrap()).unwrap();
    let g = Google::new(Arc::new(GoogleAuth::new(creds)), gcal::DEFAULT_BASE_URL).unwrap();

    let me = g.primary().await.unwrap();
    let list = g.calendars().await.unwrap();
    eprintln!(
        "primary calendar found (role {}); {} calendars on the list",
        me.role,
        list.len()
    );
    assert!(list.iter().any(|c| c.primary));

    let now = Utc::now();
    let page = g
        .events(
            &me.id,
            &EventQuery {
                time_min: now,
                time_max: now + Duration::days(7),
                updated_min: None,
            },
            None,
        )
        .await
        .unwrap();
    let read = page.items.iter().filter_map(gcal::parse).count();
    eprintln!("{} events in the next week, {read} read", page.items.len());

    // A round trip on a throwaway event, a week ahead.
    let start = (now + Duration::days(7)).naive_utc();
    let body = json!({
        "summary": "fleet calendar check (deleted at once)",
        "start": Wall::At(start).google("UTC"),
        "end": Wall::At(start + Duration::hours(1)).google("UTC"),
    });
    let made = g.insert(&me.id, &body, Notify::None).await.unwrap();
    let Some(Listed::Event(e)) = gcal::parse(&made) else {
        panic!("Google answered something that is not an event")
    };
    eprintln!("created a check event");
    let result = async {
        let renamed = g
            .patch(
                &me.id,
                &e.id,
                &json!({"summary": "fleet calendar check (renamed)"}),
                Notify::None,
                e.etag.as_deref(),
            )
            .await?;
        assert_eq!(renamed["summary"], "fleet calendar check (renamed)");
        // The first etag is stale now.
        match g
            .patch(
                &me.id,
                &e.id,
                &json!({"summary": "never"}),
                Notify::None,
                e.etag.as_deref(),
            )
            .await
        {
            Err(Failure::Conflict) => eprintln!("a stale etag is refused (412)"),
            other => panic!("a stale etag went through: {other:?}"),
        }
        Ok::<_, Failure>(())
    }
    .await;
    g.delete(&me.id, &e.id, Notify::None, None).await.unwrap();
    eprintln!("deleted the check event");
    result.unwrap();
}
