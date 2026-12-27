#!/usr/bin/env python3
"""Generate Star-Panel's voice callouts with Piper (offline text-to-speech).

    <piper-venv>/bin/python tools/gen_voice.py <betty.onnx> <gpws.onnx> [out_dir] [--samples] [--only=key,key]

Two voices: "Betty" (the cockpit warning woman: terse, flat, urgent, lines said twice) for every
warning and notice, and the "GPWS" voice (calm, even, as in an airliner) for the height callouts
(GPWS_KEYS). The speech engine is kept installed in tools/piper/ (venv + voices/, git-ignored):
    tools/piper/venv/bin/python tools/gen_voice.py tools/piper/voices/en_US-ljspeech-high.onnx \\
        tools/piper/voices/en_US-joe-medium.onnx
(LJ Speech is public domain, Joe is CC0.)

Writes one WAV per line (22.05 kHz mono 16-bit) to out_dir (default data/voice/), each run
through a light ship-intercom filter: band-limited, gently compressed, normalised. With
--samples it writes a single sample.wav of a few lines instead (for choosing a voice).

Needs: pip install piper-tts (in a venv) and a Piper voice model (.onnx + .onnx.json).
Only voices whose licence allows redistribution should be bundled (public domain, CC0, CC BY).
"""
import io, os, sys, wave
import numpy as np
from piper import PiperVoice, SynthesisConfig

# The height callouts, in the GPWS voice; everything else is Betty.
GPWS_KEYS = {"altitude", "check_altitude"} | {f"radar_{n}" for n in (500, 400, 300, 200, 100, 50, 20, 10, 5)}

# key -> what is said. Keys are what the program plays (data/voice/<key>.wav).
LINES = {
    # threat
    "warning": "Warning. Warning.",
    "danger": "Danger. Danger.",
    "missile_lock": "Missile lock. Missile lock.",
    "missile_warning": "Missile. Missile.",
    "radar_warning": "Radar. Radar.",
    "proximity": "Proximity. Proximity.",
    "taking_hits": "Taking fire.",
    "shields_dropping": "Shields dropping.",
    "shields_down": "Shields down. Shields down.",
    "front_shields_down": "Front shields down.",
    "rear_shields_down": "Rear shields down.",
    "left_shields_down": "Left shields down.",
    "right_shields_down": "Right shields down.",
    "top_shields_down": "Top shields down.",
    "bottom_shields_down": "Bottom shields down.",
    "hull_damage": "Hull damage.",
    "hull_critical": "Hull critical. Hull critical.",
    "altitude": "Terrain. Terrain.",
    "check_altitude": "Sink rate.",
    # radar altitude callouts while descending (metres above the ground)
    "radar_500": "Five hundred.",
    "radar_400": "Four hundred.",
    "radar_300": "Three hundred.",
    "radar_200": "Two hundred.",
    "radar_100": "One hundred.",
    "radar_50": "Fifty.",
    "radar_20": "Twenty.",
    "radar_10": "Ten.",
    "radar_5": "Five.",
    "job_complete": "Job completed at refinery.",
    "health_critical": "Health critical. Health critical.",
    "taking_damage": "Taking damage.",
    # life support
    "oxygen_low": "Oxygen low.",
    "oxygen_critical": "Oxygen critical. Oxygen critical.",
    "radiation_detected": "Radiation detected.",
    # navigation
    "quantum_ready": "Quantum drive ready.",
    "quantum_aligning": "Aligning for quantum.",
    "quantum_engaged": "Quantum drive engaged.",
    "arriving": "Arriving.",
    "entering_armistice": "Entering armistice zone.",
    "leaving_armistice": "Leaving armistice zone.",
    "jurisdiction_change": "Entering new jurisdiction.",
    "clearance_requested": "Clearance requested.",
    "changing_configuration": "Changing vehicle configuration.",
    "please_confirm": "Please confirm.",
    # contracts and law
    "contract_10min": "Contract expires in ten minutes.",
    "contract_2min": "Two minutes remaining on contract.",
    "contract_objective": "Objective updated.",
    "crime_stat_increased": "Crime stat increased.",
    "crime_stat_cleared": "Crime stat cleared.",
    # system
    "telemetry_connected": "Telemetry connected.",
}
def urgent(text):
    """Betty shouts it: exclamation marks make the voice push the words."""
    return text.replace(". ", "! ").rstrip(".") + "!"


SAMPLES = ["missile_lock", "radar_500", "radar_100", "altitude", "check_altitude", "oxygen_critical", "entering_armistice", "rear_shields_down"]


def intercom(x, rate, drive=1.3, peak=0.4, low=250, high=5000):
    """Ship intercom: 250 Hz - 5 kHz band, gentle compression, peak at 40% of full scale
    (-8 dBFS: the earlier -2 dBFS with stronger compression came through distorted)."""
    x = x.astype(np.float64) / 32768.0
    n = len(x)
    spec = np.fft.rfft(x, n * 2)
    f = np.fft.rfftfreq(n * 2, 1.0 / rate)
    band = (1 / np.sqrt(1 + (low / np.maximum(f, 1)) ** 4)) * (1 / np.sqrt(1 + (f / high) ** 4))
    presence = 1 + 0.35 * np.exp(-((f - 2500) / 900) ** 2)   # a little radio "bite"
    y = np.fft.irfft(spec * band * presence)[:n]
    y = np.tanh(y * drive) / np.tanh(drive)                      # gentle compression (less saturation)
    # trim leading and trailing silence, keep 30 ms
    a = np.where(np.abs(y) > 0.02)[0]
    if len(a):
        pad = int(0.03 * rate)
        y = y[max(0, a[0] - pad): a[-1] + pad]
    y = y / max(1e-6, np.max(np.abs(y))) * 10 ** (-2 / 20) * peak
    fade = int(0.006 * rate)
    if len(y) > 2 * fade:
        ramp = np.linspace(0, 1, fade)
        y[:fade] *= ramp
        y[-fade:] *= ramp[::-1]
    return (y * 32767).astype(np.int16)


def faster_higher(pcm, factor):
    """Play it back `factor` times faster and so that much higher: a woman in a hurry."""
    n = int(len(pcm) / factor)
    return np.interp(np.linspace(0, len(pcm) - 1, n), np.arange(len(pcm)), pcm.astype(np.float64)).astype(np.int16)


def speak(voice, text, cfg, style=None):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        voice.synthesize_wav(text, w, syn_config=cfg)
    buf.seek(0)
    with wave.open(buf, "rb") as r:
        rate = r.getframerate()
        pcm = np.frombuffer(r.readframes(r.getnframes()), dtype=np.int16)
    style = style or {}
    if style.get('lift'):
        pcm = faster_higher(pcm, style['lift'])
    return intercom(pcm, rate, **{k: v for k, v in style.items() if k != 'lift'}), rate


def match_loudness(pcm, target_db=-12.5, ceiling=0.9):
    """Bring the speech (samples above 2% of full scale) to the loudness Betty's clips have, so no
    voice is quieter than another, but never past `ceiling` at the peak."""
    x = pcm.astype(np.float64) / 32768.0
    talk = x[np.abs(x) > 0.02]
    if len(talk) == 0:
        return pcm
    gain = 10 ** (target_db / 20) / np.sqrt((talk ** 2).mean())
    gain = min(gain, ceiling / np.max(np.abs(x)))
    return (x * gain * 32767).astype(np.int16)


def write(path, pcm, rate):
    with wave.open(path, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(pcm.tobytes())


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    betty, gpws = PiperVoice.load(args[0]), PiperVoice.load(args[1])
    out = args[2] if len(args) > 2 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "data", "voice")
    # Betty: brisk and flat (little variation in pitch or timing); GPWS: even and unhurried
    # (the first try, flat and steady, came out computery: more variation, quicker, higher, louder)
    cfgs = {"betty": SynthesisConfig(length_scale=0.78, noise_scale=0.85, noise_w_scale=0.9),
            "gpws": SynthesisConfig(length_scale=0.98, noise_scale=0.3, noise_w_scale=0.3)}
    styles = {"betty": {"lift": 1.10, "drive": 2.4, "peak": 0.75, "low": 180, "high": 7000}, "gpws": {}}
    def say(key):
        g = key in GPWS_KEYS
        who = "gpws" if g else "betty"
        text = LINES[key] if g else urgent(LINES[key])
        pcm, rate = speak(gpws if g else betty, text, cfgs[who], styles[who])
        return (match_loudness(pcm) if g else pcm), rate
    if "--samples" in sys.argv:
        parts, rate = [], None
        for key in SAMPLES:
            pcm, rate = say(key)
            parts += [pcm, np.zeros(int(0.45 * rate), dtype=np.int16)]
        os.makedirs(out, exist_ok=True)
        write(os.path.join(out, "sample.wav"), np.concatenate(parts), rate)
        print("wrote", os.path.join(out, "sample.wav"))
        return
    os.makedirs(out, exist_ok=True)
    only = next((a.split("=", 1)[1].split(",") for a in sys.argv if a.startswith("--only=")), None)
    lines = {k: v for k, v in LINES.items() if only is None or k in only}
    total = 0
    for key in lines:
        pcm, rate = say(key)
        write(os.path.join(out, f"{key}.wav"), pcm, rate)
        total += pcm.nbytes
    print(f"wrote {len(lines)} lines to {os.path.normpath(out)} ({total / 1e6:.1f} MB)")


if __name__ == "__main__":
    main()
