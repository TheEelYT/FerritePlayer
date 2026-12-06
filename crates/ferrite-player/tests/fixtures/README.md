# Generated audio fixture

`tone.flac` is a generated 440 Hz sine wave, mono, 48 kHz, 16-bit, with a duration of 250 ms. It contains no recordings or third-party compositions. It is distributed under the project license. WAV integration tests synthesize their own samples in memory.

Regenerate the FLAC fixture with this command from this folder. FFmpeg is only a fixture-generation tool.

```sh
ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.25" -map_metadata -1 -c:a flac -metadata_header_padding 0 tone.flac
```


`stereo.flac` contains two generated tones, 440 Hz on the left and 660 Hz on the right, for 100 ms at 48 kHz and 24 bit. It follows the same licensing terms.

```sh
ffmpeg -f lavfi -i "aevalsrc=0.2*sin(2*PI*440*t)|0.1*sin(2*PI*660*t):sample_rate=48000:duration=0.1" -map_metadata -1 -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 -metadata_header_padding 0 stereo.flac
```


## MP3 fixtures

`mp3-vbr.mp3` contains two seconds of generated stereo tones at 44.1 kHz with ID3v2, ID3v1, and Xing timing. The two CBR fixtures are short mono tones without tags or a Xing/Info header. They cover MPEG-2 at 16 kHz and MPEG-2.5 at 8 kHz. These are generated signals distributed under the project license.

Regenerate the fixtures in this folder with FFmpeg and libmp3lame. Playback and the test suite use the checked-in files.

```sh
ffmpeg -f lavfi -i 'aevalsrc=0.16*sin(2*PI*440*t)|0.12*sin(2*PI*660*t):s=44100:d=2' -af 'afade=t=in:d=0.015,afade=t=out:st=1.985:d=0.015' -map_metadata -1 -metadata 'title=FerritePlayer generated VBR tone' -c:a libmp3lame -q:a 4 -write_xing 1 -id3v2_version 3 -write_id3v1 1 mp3-vbr.mp3
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=16000:duration=0.3' -map_metadata -1 -c:a libmp3lame -b:a 32k -write_xing 0 -id3v2_version 0 mp3-cbr-16k.mp3
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=8000:duration=0.3' -map_metadata -1 -c:a libmp3lame -b:a 16k -write_xing 0 -id3v2_version 0 mp3-cbr-8k.mp3
```

## Ogg Opus fixture

`stereo.opus` contains 1.375 seconds of generated 440 Hz left and 660 Hz right tones, with short fades and a title tag. The 48 kHz fixture exercises encoder pre-skip, the final granule trim, and multiple Ogg pages. It is distributed under the project license. Regenerate it with FFmpeg and libopus from this folder.

```sh
ffmpeg -f lavfi -i 'aevalsrc=0.22*sin(2*PI*440*t)|0.13*sin(2*PI*660*t):s=48000:d=1.375' -af 'afade=t=in:d=0.01,afade=t=out:st=1.365:d=0.01' -map_metadata -1 -metadata 'title=FerritePlayer generated stereo Opus' -c:a libopus -b:a 80k -frame_duration 20 -page_duration 200000 stereo.opus
```

### Packet-preserving passthrough fixture

`stereo-passthrough.opus` repackages the 70 original packets from `stereo.opus` at their full 20 ms lengths. An Ogg packet repack sets OpusHead pre-skip to zero, retains OpusTags, and sets audio page granules to 960 times the cumulative completed packet count. It preserves the packet bytes and their page boundaries. It plays for 1.400 seconds including the encoder delay and padding in the source packets.

## WebM/Opus and MP4/AAC fixtures

These generated tones and the solid-color video are distributed under the project license. The WebM files exercise mono and stereo decoding, Opus delay and end trimming, and selecting audio from a file that also carries video. The AAC-LC files cover a fast-start M4A and a fragmented MP4. Regenerate from this directory with FFmpeg. FFmpeg is only used to generate the fixtures.

```sh
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=48000:duration=0.25' -map_metadata -1 -c:a libopus -b:a 48k mono.webm
ffmpeg -f lavfi -i 'color=c=blue:size=32x32:rate=10:duration=1.4' -f lavfi -i 'aevalsrc=0.22*sin(2*PI*440*t)|0.13*sin(2*PI*660*t):s=48000:d=1.375' -map_metadata -1 -c:v libvpx-vp9 -deadline realtime -c:a libopus -b:a 64k stereo-video.webm
ffmpeg -f lavfi -i 'aevalsrc=0.22*sin(2*PI*440*t)|0.13*sin(2*PI*660*t):s=44100:d=0.5' -map_metadata -1 -c:a aac -b:a 96k -movflags +faststart stereo.m4a
ffmpeg -f lavfi -i 'sine=frequency=440:sample_rate=48000:duration=0.5' -map_metadata -1 -c:a aac -b:a 64k -movflags +empty_moov+default_base_moof+frag_keyframe -frag_duration 150000 mono-fragmented.mp4
```

The stereo `stereo-mediafoundation.m4a` fixture uses the Windows Media Foundation AAC encoder. It reproduces the old decoder's trailing-bits error using generated audio. Regeneration requires a Windows FFmpeg build with the `aac_mf` encoder.

```sh
ffmpeg -f lavfi -i 'aevalsrc=0.22*sin(2*PI*440*t)|0.13*sin(2*PI*660*t):s=44100:d=0.4' -map_metadata -1 -c:a aac_mf -b:a 128k -movflags +faststart stereo-mediafoundation.m4a
```
