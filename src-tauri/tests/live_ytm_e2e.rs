use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use ytm_desktop_lib::cache::AppCache;
use ytm_desktop_lib::windows::current_memory_stats;
use ytm_desktop_lib::ytm::YtmService;

#[tokio::test]
#[ignore = "Live network test against music.youtube.com"]
async fn live_youtube_music_catalog_mixed_playlists_and_radio() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("ytm_desktop_lib=debug,rustypipe=warn")
        .with_test_writer()
        .try_init();
    let uniq = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ytm-live-e2e-{uniq}"));
    let cache = Arc::new(AppCache::open(&dir).expect("open cache"));
    let ytm = Arc::new(YtmService::new(Arc::clone(&cache)).expect("init ytm service"));

    // 1. Live Home feed
    let home = ytm.fetch_home().await.expect("fetch live YTM home");
    println!(
        "LIVE HOME: quick_picks={}, shelves={}",
        home.quick_picks.len(),
        home.shelves.len()
    );
    assert!(
        !home.quick_picks.is_empty() || !home.shelves.is_empty(),
        "Expected live YouTube Music Home content"
    );

    // 2. Live Search (testing track: "Line Without a Hook") + Live Synced Lyrics (LRCLIB + SQLite cache)
    let search = ytm
        .search("Line Without a Hook")
        .await
        .expect("live search");
    println!(
        "LIVE SEARCH: tracks={}, albums={}, artists={}, playlists={}",
        search.tracks.len(),
        search.albums.len(),
        search.artists.len(),
        search.playlists.len()
    );
    assert!(!search.tracks.is_empty(), "Expected live search tracks");
    let track = search.tracks[0].clone();
    println!(
        "TOP RESULT: '{}' by '{}' (id={}, dur={}s)",
        track.title, track.artist, track.id, track.duration_secs
    );

    let t_lyrics = Instant::now();
    let lyrics = ytm.fetch_lyrics(&track).await;
    println!(
        "LIVE LYRICS ({:.0}ms): synced_lines={}, has_plain={}, source='{}'",
        t_lyrics.elapsed().as_millis(),
        lyrics.synced.len(),
        lyrics.plain.is_some(),
        lyrics.source
    );
    assert!(
        !lyrics.synced.is_empty(),
        "Expected real synced lyrics from LRCLIB for '{}'",
        track.title
    );
    let cached_lyrics = cache
        .load_cached_lyrics(&track.id)
        .expect("lyrics must be cached in SQLite");
    assert_eq!(cached_lyrics.synced.len(), lyrics.synced.len());

    // 3. Live Instant Search Dropdown + Structured Artist Search + Full Artist Page (with Similar Artists & SQLite cache)
    let t_inst = Instant::now();
    let instant = ytm.instant_search("Daft Punk").await;
    println!(
        "LIVE INSTANT SEARCH ({:.0}ms): suggestions={}, top_artist={:?}, songs={}",
        t_inst.elapsed().as_millis(),
        instant.suggestions.len(),
        instant.top_artist.as_ref().map(|a| &a.name),
        instant.songs.len()
    );
    assert!(!instant.suggestions.is_empty(), "Expected instant autocomplete suggestions");
    assert!(!instant.songs.is_empty(), "Expected playable songs in instant dropdown");

    let artist_search = ytm.search("Daft Punk").await.expect("live artist search");
    let top_artist = artist_search
        .top_artist
        .clone()
        .expect("Expected top_artist card when searching an artist");
    println!(
        "STRUCTURED ARTIST SEARCH: top_artist='{}' (id={}, subs={:?}), tracks={}",
        top_artist.name,
        top_artist.id,
        top_artist.subscribers,
        artist_search.tracks.len()
    );
    assert!(!artist_search.tracks.is_empty(), "Expected artist tracks under top artist card");

    let artist_page = ytm
        .fetch_artist(&top_artist.id)
        .await
        .expect("fetch full Artist page");
    println!(
        "ARTIST PAGE: '{}' | subs='{}' | tracks={} | albums={} | similar_artists={} | radio_id={:?}",
        artist_page.title,
        artist_page.subtitle,
        artist_page.tracks.len(),
        artist_page.albums.len(),
        artist_page.related_artists.len(),
        artist_page.radio_id
    );
    assert!(!artist_page.tracks.is_empty(), "Expected Artist Top Songs");
    assert!(!artist_page.albums.is_empty(), "Expected Artist Albums & Singles");
    let cached_artist = ytm
        .load_cached_artist(&top_artist.id)
        .expect("Artist page must be cached in SQLite");
    assert_eq!(cached_artist.title, artist_page.title);

    // 4. Live HD Artwork Upgrade verification (including "Bonfire - You Make Me Feel"!)
    let bonfire = ytm
        .search("Bonfire You Make Me Feel")
        .await
        .expect("live search Bonfire - You Make Me Feel");
    assert!(!bonfire.tracks.is_empty(), "Expected Bonfire track result");
    let btrack = &bonfire.tracks[0];
    let hd_art = ytm_desktop_lib::ytm::upgrade_artwork_url(&btrack.artwork_url, 1000);
    println!("BONFIRE HD ARTWORK: '{}' -> {}", btrack.title, hd_art);
    assert!(
        hd_art.contains("=w1000-h1000-l90-rj") || hd_art.contains("maxresdefault.jpg"),
        "Expected upgraded HD cover URL, got {hd_art}"
    );
    let art_resp = cache.http_client().get(&hd_art).send().await.expect("fetch HD cover");
    println!("BONFIRE HD ARTWORK HTTP STATUS: {}", art_resp.status());
    assert!(art_resp.status().is_success(), "Upgraded HD artwork URL must resolve HTTP 200");

    let rgb = cache.get_or_extract_ambient_rgb(&track.artwork_url).await;
    println!("AMBIENT RGB: {:?}", rgb);

    // 5. Live Song-Specific Radio Mix (`RDAMVM{video_id}`) + Canonical Deduplication + Clean Artists
    let t_rad = Instant::now();
    let radio_resp = ytm
        .fetch_song_radio(&track.id, None)
        .await
        .expect("fetch song-specific RDAMVM radio mix");
    println!(
        "LIVE SONG RADIO ({}ms): playlist_id='{}', tracks={}, has_continuation={}, first='{}' by '{}'",
        t_rad.elapsed().as_millis(),
        radio_resp.playlist_id,
        radio_resp.tracks.len(),
        radio_resp.next_continuation.is_some(),
        radio_resp.tracks.first().map(|t| t.title.as_str()).unwrap_or(""),
        radio_resp.tracks.first().map(|t| t.artist.as_str()).unwrap_or(""),
    );
    assert!(radio_resp.tracks.len() >= 10, "Expected >= 10 tailored song radio tracks");
    assert!(
        !radio_resp.tracks.iter().any(|t| t.id == track.id),
        "Seed track should not duplicate inside Up Next radio queue"
    );
    for t in &radio_resp.tracks {
        assert!(
            !t.artist.starts_with("Song •") && !t.artist.starts_with("Video •"),
            "Dirty media-type prefix leaked into artist: {}",
            t.artist
        );
    }
    for i in 0..radio_resp.tracks.len() {
        for j in (i + 1)..radio_resp.tracks.len() {
            assert!(
                !ytm_desktop_lib::ytm::tracks_are_canonical_duplicates(
                    &radio_resp.tracks[i],
                    &radio_resp.tracks[j]
                ),
                "Duplicate radio pair found: '{}' ({}) vs '{}' ({})",
                radio_resp.tracks[i].title,
                radio_resp.tracks[i].artist,
                radio_resp.tracks[j].title,
                radio_resp.tracks[j].artist,
            );
        }
    }

    // 5a. Live Synced Lyrics Regression Check: "Warriors — Song • League of Legends, 2WEI & Edda Hayes"
    let warriors_dirty = ytm_desktop_lib::models::Track {
        id: "aR-KAldshAE".to_string(),
        title: "Warriors".to_string(),
        artist: "Song • League of Legends, 2WEI & Edda Hayes".to_string(),
        artist_id: None,
        album: None,
        album_id: None,
        duration_secs: 214,
        artwork_url: String::new(),
        is_liked: false,
        ambient_rgb: ytm_desktop_lib::models::default_ambient_rgb(),
        ambient_palette: ytm_desktop_lib::models::default_ambient_palette(),
        set_video_id: None,
        bpm: None,
        camelot_key: None,
        gain_db: None,
    };
    let t_war = Instant::now();
    let warriors_lyrics = ytm.fetch_lyrics(&warriors_dirty).await;
    println!(
        "LIVE WARRIORS SYNCED LYRICS ({}ms): synced_lines={}, source='{}'",
        t_war.elapsed().as_millis(),
        warriors_lyrics.synced.len(),
        warriors_lyrics.source
    );
    assert!(
        warriors_lyrics.synced.len() >= 10,
        "Expected real synced lyrics for Warriors (League of Legends, 2WEI & Edda Hayes), got {}",
        warriors_lyrics.synced.len()
    );

    // 5b. Live Deezer BPM & Loudness Features + SQLite Cache
    let t_dz = Instant::now();
    let features = ytm.fetch_track_audio_features(&track).await;
    println!(
        "LIVE DEEZER FEATURES ({}ms): video={}, bpm={:.1}, gain_db={:?}",
        t_dz.elapsed().as_millis(),
        features.video_id,
        features.bpm,
        features.gain_db
    );
    assert!(
        cache.load_cached_audio_features(&track.id).is_some(),
        "Deezer audio features must be cached in SQLite"
    );

    // 5c. Live SponsorBlock music_offtopic segment check + SQLite cache
    let t_sb = Instant::now();
    let seg = ytm
        .fetch_track_segments(&track.id, f64::from(track.duration_secs))
        .await;
    println!(
        "LIVE SPONSORBLOCK ({}ms): video={}, intro_end={:.1}s, outro_start={:?}",
        t_sb.elapsed().as_millis(),
        seg.video_id,
        seg.intro_end_secs,
        seg.outro_start_secs
    );
    assert!(t_sb.elapsed().as_millis() < 2500, "SponsorBlock must respect non-blocking timeout");

    // 6. Live Fast-Path Mixed/Mix Playlist (`RD...` direct pooled HTTP/2 -> Page 1 + SQLite cache!)
    let mix_id = "RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs";
    let t_mix = Instant::now();
    let playlist = ytm
        .fetch_playlist(mix_id)
        .await
        .expect("fetch mixed-album YTM playlist via fast-path without crash");
    let mix_ms = t_mix.elapsed().as_millis();
    println!(
        "LIVE FAST-PATH MIX PLAYLIST ({mix_ms}ms): '{}' ({} tracks, has_more={}, first='{}' by '{}')",
        playlist.title,
        playlist.tracks.len(),
        playlist.next_continuation.is_some(),
        playlist.tracks[0].title,
        playlist.tracks[0].artist,
    );
    assert!(
        playlist.tracks.len() >= 10,
        "Expected mixed playlist tracks, got {}",
        playlist.tracks.len()
    );
    assert!(
        !playlist.is_owned,
        "Public RD... mix playlist must not be flagged as user-owned"
    );

    let t_cache = Instant::now();
    let cached_pl = ytm
        .load_cached_playlist(mix_id)
        .expect("playlist must be cached in SQLite");
    let cache_ms = t_cache.elapsed().as_millis();
    println!("SQLITE CACHED PLAYLIST LOAD: {cache_ms}ms ({} tracks)", cached_pl.tracks.len());
    assert!(cache_ms < 50, "Cached playlist load must be < 50ms");
    assert_eq!(cached_pl.tracks.len(), playlist.tracks.len());

    let mem = current_memory_stats(false, cache.art_lru_len());
    println!(
        "RUST CORE LIVE MEMORY: {:.1} MB (art_lru={})",
        mem.rust_core_mb, mem.art_cache_entries
    );

    let _ = std::fs::remove_dir_all(&dir);
}
