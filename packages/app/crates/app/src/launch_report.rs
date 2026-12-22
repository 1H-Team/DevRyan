//! What the app owes the program that started it (`packages/native/crates/app-update`,
//! which defines the interface): word that its first real frame is on screen.
//! The other half, a clean end when it is told to stop, is `window.rs`'s: a
//! stop signal quits as Command-Q does, the server first.

/// Called once, when the first frame with content is on screen; every screen of the lifecycle counts.
///
/// The one place for the updater's report. Until its crate is there nobody listens.
pub fn first_frame() {
    milestone("first-frame");
}

/// A moment the test driver measures, on stdout with the wall-clock time. Nothing in the product's build.
pub(crate) fn milestone(name: &str) {
    #[cfg(feature = "driver")]
    {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |at| at.as_millis() as u64);
        println!("{}", serde_json::json!({ "milestone": name, "at": at }));
    }
    #[cfg(not(feature = "driver"))]
    let _ = name;
}
