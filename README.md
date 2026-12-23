# ZestQuantum

Find the lowest stable PipeWire latency for your hardware.

![ZestQuantum showing the current clock, the devices and a timeline of audio errors](images/zestquantum-tiny-skia.png)

Every device in a PipeWire graph runs at one shared buffer size, the *quantum*, and one device acts as the clock. A single wireless dongle with uneven timing can make everything crackle, and the usual answer is to raise the buffer for the whole system. ZestQuantum looks for a fix on the device that causes the trouble, so the rest can stay fast.

## What it does

- **Tunes automatically.** It tests the devices you choose together, works out the clock, scheduling mode, period and headroom each device needs, and writes the WirePlumber and PipeWire configuration for the lowest latency that runs without errors.
- **Shows what is happening now.** The current clock and quantum, and the period, headroom and samples waiting in the buffer of each device.
- **Shows what went wrong, and when.** Xruns, resyncs, lost devices, USB disconnects and clock changes on one timeline, going back to when the computer started.

This is an early release. The automatic tuning has been tested against simulated devices, and needs more testing on real hardware. Please open an issue with what it did on yours.

## Tuning

1. Plug in every sound device you want to tune. Idle devices play silence during the test, and microphones are opened but nothing is recorded. Start the audio apps you normally use, because they count too.
2. Untick any device you do not want to tune, choose the lowest quantum to try, and press **Tune my hardware**.
3. Wait two to eight minutes. Sound will crackle during the test, and cuts out briefly if WirePlumber has to restart.

If a test fails, a device disconnects, or you press **Stop and restore**, your previous settings come back. If the app is killed during a test, they come back the next time it starts.

**Undo tuning** removes everything it saved. It only writes these files, and leaves your other configuration alone:

| File in `~/.config` | Contents |
|---|---|
| `wireplumber/wireplumber.conf.d/90-zestquantum.conf` | Scheduling mode, period, headroom and clock priority for each device |
| `pipewire/pipewire.conf.d/90-zestquantum.conf` | The quantum |
| `zestquantum/tuning.json` | What was tuned, for later runs and undo |

Bigger buffers do not help a device that keeps dropping off USB. If the timeline shows that, try another port or cable.

## Install

You need Rust 1.97 or newer, PipeWire with its command line tools (`pw-top`, `pw-dump`, `pw-metadata`), WirePlumber 0.5 or newer, and systemd.

```sh
git clone https://github.com/lemonxah/zestquantum
cd zestquantum
cargo build --release
./target/release/zestquantum
```

With [just](https://github.com/casey/just), `just build` followed by `sudo just install` puts it in `/usr/local`.

## License

MIT
