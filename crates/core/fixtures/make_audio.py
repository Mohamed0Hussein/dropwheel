"""Makes the sound fixtures with ffmpeg. Run from anywhere:

    python crates/core/fixtures/make_audio.py

Each is one second of stereo: 440 Hz on the left and 880 Hz, at half the level, on the
right, so tests can tell the channels, the pitch and the level apart.
"""

import pathlib
import struct
import subprocess

HERE = pathlib.Path(__file__).resolve().parent
TONE = "sine=440:d=1:r={r},volume=4[l];sine=880:d=1:r={r},volume=2[r];[l][r]join=2:stereo"
TAGS = ["-metadata", "title=Tone", "-metadata", "artist=مختبر الصوت", "-metadata", "comment=made at home"]


def ffmpeg(name, *args, rate=44100, tags=True):
    subprocess.run(
        ["ffmpeg", "-y", "-v", "error", "-filter_complex", TONE.format(r=rate) + "[a]", "-map", "[a]"]
        + [*args, *(TAGS if tags else []), HERE / name],
        check=True,
    )


ffmpeg("tone.wav", "-c:a", "pcm_s16le")
ffmpeg("tone.aiff", "-c:a", "pcm_s16be", "-write_id3v2", "1", rate=22050)
ffmpeg("tone.flac", "-c:a", "flac", "-sample_fmt", "s32", rate=48000)
ffmpeg("tone.mp3", "-b:a", "96k", "-id3v2_version", "3", "-write_id3v1", "1")
ffmpeg("tone.m4a", "-c:a", "aac", "-b:a", "96k", "-metadata", "creation_time=2024-05-06T07:08:09")
ffmpeg("tone.aac", "-c:a", "aac", "-b:a", "96k", tags=False)
ffmpeg("tone.ogg", "-c:a", "libvorbis", "-q:a", "2")
ffmpeg("tone.opus", "-c:a", "libopus", "-b:a", "64k", rate=48000)

# What a field recorder adds to a WAV: a "bext" chunk naming its owner.
path = HERE / "tone.wav"
data = path.read_bytes()
bext = b"recorded by Sam".ljust(602, b"\0")
data = data[:12] + b"bext" + struct.pack("<I", len(bext)) + bext + data[12:]
path.write_bytes(data[:4] + struct.pack("<I", len(data) - 8) + data[8:])

# Damaged: cut in the middle, and a header with noise behind it.
(HERE / "truncated.mp3").write_bytes((HERE / "tone.mp3").read_bytes()[:5000])
(HERE / "garbage.flac").write_bytes(b"fLaC" + bytes(range(256)) * 4)
(HERE / "garbage.wav").write_bytes(b"RIFF\xff\xff\xff\xffWAVE" + bytes(range(256)) * 4)
