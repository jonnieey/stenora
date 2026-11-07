# Real-media corpus

A tiny synthetic corpus used by the feature-gated playback tests. Both files
are pure sine tones generated with ffmpeg; they contain no personal data and no
third-party audio.

| File | Length | Signal |
| --- | --- | --- |
| `tone-6s.flac` | 6.000 s | 440 Hz mono, 44.1 kHz |
| `tone-3s.flac` | 3.000 s | 880 Hz mono, 44.1 kHz |

Regenerate with:

```sh
ffmpeg -f lavfi -i "sine=frequency=440:duration=6:sample_rate=44100" \
    -ac 1 -c:a flac fixtures/media/tone-6s.flac
ffmpeg -f lavfi -i "sine=frequency=880:duration=3:sample_rate=44100" \
    -ac 1 -c:a flac fixtures/media/tone-3s.flac
```

Run the corpus tests with:

```sh
cargo test --features real-media -- --nocapture
```

The feature is opt-in because `mpv` is a runtime dependency; the normal
`cargo test` suite uses the deterministic `FakePlayer` instead.
