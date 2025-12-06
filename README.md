# Tidalrs

A comprehensive Rust client library for the Tidal music streaming service API. This library provides automatic token refresh and a clean, type-safe interface for interacting with Tidal's music catalog and user data.

## Features

- **Complete Music API**: Access tracks, albums, artists, and playlists
- **Audio Streaming**: Get streaming URLs for tracks in various quality levels
- **Advanced Search**: Search across all content types with filtering
- **User Management**: Manage favorites, playlists, and user data
- **OAuth2 Authentication**: Device flow authentication with automatic token refresh
- **Type Safety**: Comprehensive type definitions for all Tidal API responses
- **Cross-Platform**: Works on all platforms supported by Rust
- **Minimal Dependencies**: No async runtime required — uses sync HTTP under the hood

## Quick Start

Add this to your `Cargo.toml`:

```toml
[dependencies]
tidalrs = "0.5.0"
```

### Basic Usage

```rust
use tidalrs::{TidalClient, AudioQuality};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create a client with your Tidal client ID
    let client = TidalClient::new("your_client_id".to_string());
    
    // Authenticate using device flow
    let device_auth = client.device_authorization()?;
    println!("Visit: {}", device_auth.url);
    println!("Enter code: {}", device_auth.user_code);
    
    // After user authorizes, complete the flow
    let authz_token = client.authorize(&device_auth.device_code, "your_client_secret")?;
    
    // Now you can use the authenticated client
    let track = client.track(123456789)?;
    println!("Track: {} by {}", track.title, track.artists[0].name);

    // Get the streaming URL
    let track_stream = client.track_stream(123456789, AudioQuality::Lossless)?;
    if let Some(url) = track_stream.primary_url() {
        println!("Stream URL: {}", url);
    }
    
    Ok(())
}
```

### Using Existing Authentication

If you already have authentication tokens:

```rust
use tidalrs::{TidalClient, Authz};

let authz = Authz::new(
    "access_token".to_string(),
    "refresh_token".to_string(),
    user_id,
    Some("US".to_string()),
);

let client = TidalClient::new("your_client_id".to_string())
    .with_authz(authz);
```

## API Overview

### Authentication

The library supports Tidal's OAuth2 device flow authentication:

```rust
// Start device authorization
let device_auth = client.device_authorization()?;

// User visits the URL and enters the code
println!("Visit: {}", device_auth.url);
println!("Code: {}", device_auth.user_code);

// Complete authorization
let authz_token = client.authorize(&device_auth.device_code, client_secret)?;
```

### Searching

Search across all content types:

```rust
use tidalrs::{SearchQuery, ResourceType};

let mut query = SearchQuery::new("Radiohead");
query.limit = Some(10);
query.search_types = Some(vec![ResourceType::Artist, ResourceType::Album]);

let results = client.search(query)?;

for artist in results.artists.items {
    println!("Artist: {}", artist.name);
}

for album in results.albums.items {
    println!("Album: {}", album.title);
}
```

### Tracks

Get track information and streaming URLs:

```rust
// Get track details
let track = client.track(123456789)?;
println!("{} - {}", track.title, track.artists[0].name);

// Get streaming URL
let stream = client.track_stream(123456789, AudioQuality::Lossless)?;
if let Some(url) = stream.primary_url() {
    println!("Stream URL: {}", url);
}

// Add to favorites
client.add_favorite_track(123456789)?;
```

### Albums

Work with albums and their tracks:

```rust
// Get album information
let album = client.album(987654321)?;
println!("Album: {}", album.title);

// Get album tracks
let tracks = client.album_tracks(987654321, Some(0), Some(50))?;
for track in tracks.items {
    println!("Track {}: {}", track.track_number, track.title);
}

// Add album to favorites
client.add_favorite_album(987654321)?;
```

### Artists

Explore artist information and their albums:

```rust
// Get artist details
let artist = client.artist(456789123)?;
println!("Artist: {}", artist.name);

// Get artist's albums
let albums = client.artist_albums(456789123, None, Some(0), Some(20))?;
for album in albums.items {
    println!("Album: {}", album.title);
}
```

### Playlists

Manage playlists and their contents:

```rust
// Create a new playlist
let playlist = client.create_playlist("My Playlist", "A great playlist")?;
println!("Created playlist: {}", playlist.title);

// Add tracks to playlist
let track_ids = vec![123456789, 987654321];
client.add_tracks_to_playlist(&playlist.uuid, &playlist.etag.unwrap(), track_ids, false)?;

// Get playlist tracks
let tracks = client.playlist_tracks(&playlist.uuid, Some(0), Some(100))?;
for track in tracks.items {
    println!("Track: {}", track.title);
}

// Remove a track from playlist
client.remove_track_from_playlist(&playlist.uuid, &playlist.etag.unwrap(), 123456789)?;
```

### User Favorites

Manage user's favorite content:

```rust
// Get favorite tracks
let favorite_tracks = client.favorite_tracks(Some(0), Some(50), None, None)?;
for fav_track in favorite_tracks.items {
    println!("Favorite: {}", fav_track.item.title);
}

// Get favorite albums
let favorite_albums = client.favorite_albums(Some(0), Some(20), None, None)?;
for fav_album in favorite_albums.items {
    println!("Favorite album: {}", fav_album.item.title);
}

// Get favorite artists
let favorite_artists = client.favorite_artists(Some(0), Some(20), None, None)?;
for fav_artist in favorite_artists.items {
    println!("Favorite artist: {}", fav_artist.item.name);
}
```

## Audio Quality

The library supports all Tidal audio quality levels:

```rust
use tidalrs::AudioQuality;

// Available quality levels:
// - AudioQuality::Low
// - AudioQuality::High  
// - AudioQuality::Lossless
// - AudioQuality::HiResLossless

let stream = client.track_stream(track_id, AudioQuality::Lossless)?;
```

## Configuration

Configure the client for different regions and locales:

```rust
let client = TidalClient::new("client_id".to_string())
    .with_country_code("GB".to_string())  // United Kingdom
    .with_locale("en_GB".to_string())     // British English
    .with_device_type(DeviceType::Browser)
    .with_max_backoff_millis(10_000);     // Rate limit backoff ceiling
```

## Token Refresh

The client automatically handles token refresh, but you can also set up callbacks:

```rust
let client = TidalClient::new("client_id".to_string())
    .with_authz_refresh_callback(|new_authz| {
        println!("Tokens refreshed for user: {}", new_authz.user_id);
        // Save the new tokens to persistent storage
    });
```

## Playing Audio

The library provides streaming URLs that you can use with your preferred audio playback solution:

```rust
use tidalrs::{TidalClient, AudioQuality};

let stream = client.track_stream(track_id, AudioQuality::Lossless)?;

if let Some(url) = stream.primary_url() {
    // Use the URL with your audio library of choice:
    // - rodio
    // - symphonia  
    // - cpal
    // - or download with ureq/reqwest and decode
    println!("Stream URL: {}", url);
}

// For DASH streaming, use track_dash_playback_info:
let dash_info = client.track_dash_playback_info(track_id, AudioQuality::HiResLossless)?;
let manifest = dash_info.unpack_manifest()?;
println!("DASH manifest: {}", manifest);
```

## Examples

Check the `examples/` directory for complete working examples:

- `authentication.rs` - OAuth2 device flow authentication
- `basic_search.rs` - Simple search functionality
- `album_exploration.rs` - Working with albums and tracks
- `playlist_management.rs` - Creating and managing playlists
- `audio_streaming.rs` - Getting streaming URLs
- `favorites_management.rs` - Managing user favorites

Run an example:

```bash
cargo run --example basic_search
```

## Requirements

- Rust 1.70+
- Valid Tidal API client credentials

## License

This project is licensed under the MIT License - see the LICENSE file for details.

## Contributing

Contributions are welcome! Please feel free to submit a Pull Request.

## Disclaimer

This library is not officially affiliated with Tidal. Use at your own risk and ensure compliance with Tidal's Terms of Service.