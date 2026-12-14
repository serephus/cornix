# cornix

Small from-scratch Rust firmware for the Corne v4.1 (RP2040).

- One UF2 for both halves; on v4.1 either half can be the main board.
- v4.1 split LED data is sent only when it changes; ordinary polls stay small.
- 42 keys; the 4 extra keys are ignored.
- Static Norman keymap in `src/keymap.rs`.
- Per-key backlight scaled by lifetime key frequency.
- Persistent counters in the last 16 KB of flash.
- Green `#00ff30` default lighting, total-normalized with `B_MAX = 80` and
  `BRIGHTNESS_DIVISOR = 3`. color is switchable over USB.
- USB CDC serial export of live counters on the main half.

## Build

Requires Nix with flakes.

```sh
# v4.1 default
nix run .#uf2

# explicit v4.1
nix run .#uf2-v41
```

Outputs:

```text
target/thumbv6m-none-eabi/release/cornix-v41.uf2
```

v4.0 fallback:

```sh
nix run .#uf2-v40
```

```text
target/thumbv6m-none-eabi/release/cornix-v40.uf2
```

## Flash

Enter the RP2040 bootloader on the half you are flashing:

- hold its bootmagic key while plugging USB (left: Escape; right: Backspace, the outermost top-row key)
- or double-tap RESET
- or hold the physical BOOT button

Then:

```sh
nix shell nixpkgs#picotool -c picotool load -x -v \
  target/thumbv6m-none-eabi/release/cornix-v41.uf2
```

Flash the same file to both halves.

On v4.1, the half with USB plugged in becomes the main/central board; plug only one half into USB. The v4.0 fallback still uses the left half as main, so use the left USB port.

Counters are stored on the active main half. Switching which half is main uses that half's stored counters; they are not merged across halves.

## Export and import

The main half exposes a USB CDC serial interface in addition to the keyboard. It accepts line-based commands:

```text
dump                # response: OK CORNIX_FREQ 1 <total> <c0> ... <c41>
freq                # alias for dump
help                # list commands
color               # show the current LED color
color next          # cycle through presets
color green         # presets: green, red, blue, white, amber, cyan, off
color 3366ff        # custom RRGGBB
import confirm <total> <c0> ... <c41>
                    # replace counters (import alone is rejected)
clear confirm       # zero the counters (clear alone is rejected)
```

Index order matches `src/keymap.rs`: 0–20 are the left half, 21–41 the right half. Imported counts must fit in `u32`, and `<total>` must equal their sum.

`color` is runtime-only; a reboot returns to `LED_COLOR` from `src/config.rs`. The color is carried in the split LED frame, so both halves change together. `clear confirm` and `import confirm` update RAM immediately and queue a flash save through the normal storage path.

Use the included host tool (Python 3, no extra packages):

```sh
# CSV to stdout
tools/cornix_freq.py

# JSON to stdout
tools/cornix_freq.py --json

# timestamped backup file
tools/cornix_freq.py backup
tools/cornix_freq.py backup --directory ~/key-stats

# import JSON or CSV counters (backs up first; use --force to skip)
tools/cornix_freq.py import dump.json
tools/cornix_freq.py import counts.csv

# LED color
tools/cornix_freq.py color
tools/cornix_freq.py color green
tools/cornix_freq.py color next

# clear (backs up first; use --force to skip)
tools/cornix_freq.py clear

# explicit port
tools/cornix_freq.py dump --port /dev/ttyACM0

# or through the flake app
nix run .#freq -- --json
nix run .#freq -- backup
```

`import` accepts the JSON produced by `--json` or the `index,count` CSV produced by `dump`. It backs up the current counters before replacing them unless `--force` is used.

The tool autodetects `/dev/serial/by-id/usb-*cornix*`, then `/dev/ttyACM*`. On Linux, your user usually needs to be in the `dialout` group to open the port.

The dump is read from RAM, so it includes presses newer than the last flash save. Only the current main half can be exported; dump each half separately if you have used both as main.

## Keymap

Edit `src/keymap.rs`, then rebuild. Layers 0–3 are used; layers 4–5 and tap dance are ignored.

## Configuration

Edit `src/config.rs`:

- `B_MAX` — maximum per-key brightness
- `BRIGHTNESS_DIVISOR` — total-normalization divisor; higher values dim the average key but raise the count at which a key saturates
- `LED_COLOR` — default RGB color (USB `color` overrides it until reboot)
- `HALF_DUPLEX_BAUD` — v4.1 split speed
- `HALF_DUPLEX_TURNAROUND_US` — v4.1 poll turnaround delay (default 1000)
- `FLUSH_INTERVAL_SECS` — counter save interval

## Recovery

Official Corne Vial recovery UF2s are used from the local, untracked `recovery/` directory. Flash the matching revision with `picotool`, then load your Vial keymap.
