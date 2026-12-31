use discord_rich_presence::{activity, DiscordIpc, DiscordIpcClient};
use std::{
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Manager};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};

const APPLICATION_ID: &str = include_str!("discord_application_id.txt");
#[derive(Clone, PartialEq, Eq)]
struct Track {
    title: String,
    artist: String,
    image: Option<String>,
    url: Option<String>,
    start: Option<i64>,
    end: Option<i64>,
}

fn track_url(raw: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("soundcloud.com" | "www.soundcloud.com")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url
            .query_pairs()
            .any(|(key, _)| key.eq_ignore_ascii_case("secret_token"))
    {
        return None;
    }
    let parts: Vec<_> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    if parts.len() != 2 || parts.iter().any(|s| s.starts_with("s-")) {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

fn cover_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https" || !(host == "sndcdn.com" || host.ends_with(".sndcdn.com")) {
        return None;
    }
    Some(url.to_string().replace("-t50x50.", "-t500x500."))
}

fn same_track(own: &Track, title: &str, artist: &str) -> bool {
    let own_title = own.title.trim().to_lowercase();
    let title = title.trim().to_lowercase();
    let artist = artist.trim().to_lowercase();
    own.artist.trim().to_lowercase() == artist
        && (own_title == title
            || own_title == format!("{artist} - {title}")
            || own_title == format!("{artist} – {title}"))
}

fn confirm_discord(client: &mut DiscordIpcClient) -> bool {
    match client.recv() {
        Ok((1, response)) => {
            response.get("evt").and_then(|v| v.as_str()) != Some("ERROR")
                && response.get("cmd").and_then(|v| v.as_str()) == Some("SET_ACTIVITY")
        }
        _ => false,
    }
}

fn timeline(now: i64, position_ticks: i64, duration_ticks: i64) -> (Option<i64>, Option<i64>) {
    if duration_ticks <= 0 || position_ticks < 0 || position_ticks > duration_ticks {
        return (None, None);
    }
    let start = now.saturating_sub(position_ticks / 10_000);
    (
        Some(start),
        Some(start.saturating_add(duration_ticks / 10_000)),
    )
}

// Only consume sessions identified as our SoundCloud application.
fn current_track(own_player: Option<&Track>) -> Option<Track> {
    let manager = SessionManager::RequestAsync().ok()?.join().ok()?;
    let sessions = manager.GetSessions().ok()?;
    for session in sessions {
        let source = session
            .SourceAppUserModelId()
            .ok()?
            .to_string()
            .to_lowercase();
        let shared_webview = source == "msedgewebview2.exe";
        if !source.contains("soundcloud") && !shared_webview {
            continue;
        }
        if session.GetPlaybackInfo().ok()?.PlaybackStatus().ok()? != PlaybackStatus::Playing {
            continue;
        }
        let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        let title = properties.Title().ok()?.to_string();
        let artist = properties.Artist().ok()?.to_string();
        if title.trim().is_empty() || artist.trim().is_empty() {
            continue;
        }
        // WebView2 uses a generic source ID. Match its metadata against our own
        // player before using it, since other apps can also host WebView2.
        if shared_webview && !own_player.is_some_and(|own| same_track(own, &title, &artist)) {
            continue;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        let (start, end) = session
            .GetTimelineProperties()
            .ok()
            .map(|t| {
                let position = t.Position().map(|x| x.Duration).unwrap_or(0);
                let end = t.EndTime().map(|x| x.Duration).unwrap_or(0);
                let beginning = t.StartTime().map(|x| x.Duration).unwrap_or(0);
                let updated = t
                    .LastUpdatedTime()
                    .map(|x| x.UniversalTime / 10_000 - 11_644_473_600_000)
                    .ok()
                    .filter(|x| *x > 0 && *x <= now)
                    .unwrap_or(now);
                timeline(
                    updated,
                    position.saturating_sub(beginning),
                    end.saturating_sub(beginning),
                )
            })
            .unwrap_or((None, None));
        let image = own_player
            .filter(|own| same_track(own, &title, &artist))
            .and_then(|own| own.image.clone());
        let url = own_player
            .filter(|own| same_track(own, &title, &artist))
            .and_then(|own| own.url.clone());
        return Some(Track {
            title,
            artist,
            image,
            url,
            start,
            end,
        });
    }
    None
}

// WebView2 may not publish a Windows media session. Read only the app's own player.
const PLAYER: &str = r#"(() => {
  if (location.hostname !== 'soundcloud.com') return null;
  const audio = document.querySelector('audio');
  const playing = !!document.querySelector('.playControls__play.playing');
  const metadata = navigator.mediaSession?.metadata;
  const badge = document.querySelector('.playbackSoundBadge__titleLink');
  const title = badge?.getAttribute('title') || badge?.lastElementChild?.textContent?.trim()
    || badge?.textContent?.trim() || metadata?.title;
  const artist = document.querySelector('.playbackSoundBadge__lightLink')?.textContent?.trim() || metadata?.artist;
  if (!title || !artist) return null;
  const clock = (selector) => {
    const element = document.querySelector(selector);
    const text = (element?.lastElementChild?.textContent || element?.textContent || '').trim();
    const negative = text.startsWith('-');
    const parts = text.replace(/^-/, '').split(':');
    if (!parts.length || parts.length > 3 || parts.some(p => !/^\d+$/.test(p))) return null;
    if (parts.slice(1).some(p => Number(p) >= 60)) return null;
    const seconds = parts.reduce((n, p) => n * 60 + Number(p), 0);
    return negative ? -seconds : seconds;
  };
  const passed = clock('.playbackTimeline__timePassed');
  const total = clock('.playbackTimeline__duration');
  const cover = document.querySelector('.playbackSoundBadge__avatar [style*="background-image"]');
  const background = cover?.style.backgroundImage || '';
  const image = background.match(/url\(["']?([^"')]+)["']?\)/)?.[1]
    || metadata?.artwork?.at(-1)?.src || '';
  return { title, artist, playing, image, url: badge?.href || '', position: passed ?? audio?.currentTime ?? 0,
    duration: total === null ? (Number.isFinite(audio?.duration) ? audio.duration : 0)
      : total < 0 ? (passed ?? 0) - total : total };
})()"#;

fn webview_track(app: &AppHandle) -> Option<(Track, bool)> {
    let window = app.get_webview_window("main")?;
    let (tx, rx) = mpsc::channel();
    window
        .eval_with_callback(PLAYER, move |value| {
            let _ = tx.send(value);
        })
        .ok()?;
    let response = rx.recv_timeout(Duration::from_secs(2)).ok()?;
    let mut data: serde_json::Value = serde_json::from_str(&response).ok()?;
    if let Some(encoded) = data.as_str() {
        data = serde_json::from_str(encoded).ok()?;
    }
    let title = data.get("title")?.as_str()?.trim().to_owned();
    let artist = data.get("artist")?.as_str()?.trim().to_owned();
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    let position = data.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let duration = data.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (start, end) = timeline(
        now,
        (position * 10_000_000.0) as i64,
        (duration * 10_000_000.0) as i64,
    );
    let playing = data
        .get("playing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let image = data
        .get("image")
        .and_then(|v| v.as_str())
        .and_then(cover_url);
    let url = data.get("url").and_then(|v| v.as_str()).and_then(track_url);
    Some((
        Track {
            title,
            artist,
            image,
            url,
            start,
            end,
        },
        playing,
    ))
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let id = APPLICATION_ID.trim();
        if !(17..=20).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_digit()) {
            return;
        }
        let mut rpc: Option<DiscordIpcClient> = None;
        let mut previous: Option<Track> = None;
        while !super::QUITTING.load(std::sync::atomic::Ordering::Relaxed) {
            {
                if rpc.is_none() {
                    let mut client = DiscordIpcClient::new(id);
                    if client.connect().is_ok() {
                        rpc = Some(client);
                    }
                }
                if let Some(client) = rpc.as_mut() {
                    let own_player = webview_track(&app);
                    let smtc = current_track(own_player.as_ref().map(|(t, _)| t));
                    let track =
                        smtc.or_else(|| own_player.and_then(|(t, playing)| playing.then_some(t)));
                    let changed = match (&previous, &track) {
                        (Some(a), Some(b)) => {
                            a.title != b.title
                                || a.artist != b.artist
                                || a.image != b.image
                                || a.url != b.url
                                || match (a.start, b.start) {
                                    (Some(x), Some(y)) => (x - y).abs() > 4000,
                                    _ => a.start != b.start,
                                }
                        }
                        (None, None) => false,
                        _ => true,
                    };
                    if changed {
                        let result = if let Some(t) = &track {
                            let mut activity = activity::Activity::new()
                                .activity_type(activity::ActivityType::Listening)
                                .details(t.title.clone())
                                .state(t.artist.clone());
                            if let (Some(start), Some(end)) = (t.start, t.end) {
                                activity = activity
                                    .timestamps(activity::Timestamps::new().start(start).end(end));
                            }
                            if let Some(image) = &t.image {
                                activity = activity
                                    .assets(activity::Assets::new().large_image(image.clone()));
                            }
                            if let Some(url) = &t.url {
                                activity = activity.buttons(vec![activity::Button::new(
                                    "Открыть трек",
                                    url.clone(),
                                )]);
                            }
                            client.set_activity(activity)
                        } else {
                            client.clear_activity()
                        };
                        if result.is_ok() && confirm_discord(client) {
                            previous = track;
                        } else {
                            let _ = client.close();
                            rpc = None;
                            previous = None;
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        if let Some(mut client) = rpc {
            let _ = client.clear_activity();
            let _ = client.close();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{cover_url, same_track, timeline, track_url, Track};
    #[test]
    fn accepts_only_soundcloud_cdn_covers() {
        assert_eq!(
            cover_url("https://i1.sndcdn.com/artworks-test-t50x50.jpg").as_deref(),
            Some("https://i1.sndcdn.com/artworks-test-t500x500.jpg")
        );
        assert!(cover_url("https://sndcdn.com.example.org/image").is_none());
        assert!(cover_url("http://i1.sndcdn.com/image").is_none());
    }
    #[test]
    fn matches_soundcloud_display_title() {
        let own = Track {
            title: "madk1d - Ветер".into(),
            artist: "madk1d".into(),
            image: None,
            url: None,
            start: None,
            end: None,
        };
        assert!(same_track(&own, "Ветер", "madk1d"));
        assert!(!same_track(&own, "Другой трек", "madk1d"));
    }
    #[test]
    fn accepts_public_track_links() {
        assert_eq!(
            track_url("https://soundcloud.com/artist/track?utm_source=test#x").as_deref(),
            Some("https://soundcloud.com/artist/track")
        );
        assert!(track_url("https://soundcloud.com/artist/track?secret_token=abc").is_none());
        assert!(track_url("https://soundcloud.com/artist/track/s-abc").is_none());
        assert!(track_url("https://soundcloud.com.example.org/artist/track").is_none());
    }
    #[test]
    fn converts_windows_ticks() {
        assert_eq!(
            timeline(100000, 100_000_000, 600_000_000),
            (Some(90000), Some(150000))
        );
        assert_eq!(timeline(100000, 1, 0), (None, None));
        assert_eq!(timeline(100000, 20, 10), (None, None));
    }
}
