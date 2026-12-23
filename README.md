# Recwren

English | [简体中文](README.zh-CN.md)

A small screen recorder for Windows. One exe, no installer. It sits in the tray: press a hotkey to start recording, press it again to stop and save an MP4.

## Features

- **Three capture modes**: the whole screen, a single window, or a region you select
- **Keystrokes**: draws pressed keys into the video, with adjustable position, size and colours
- **Mouse clicks**: shows a small ring where you click
- **Hide the taskbar**: leave the taskbar out when recording the screen
- **Sound**: records system sound and the microphone
- **Quality and frame rate**: three file size levels, 30 or 60 fps
- **Lightweight**: encodes on the graphics card and uses almost no CPU or memory while idle

![Settings window: Keys and Mouse](.github/assets/settings.png)

## Download

Download `recwren.exe` from [Releases](https://github.com/megayu/recwren/releases/latest) and run it.

Requires Windows 10 2004 or later, 64-bit.

The exe is not signed, so Windows may show "Windows protected your PC". Click "More info", then "Run anyway".

## Usage

Recwren shows an icon in the tray. Double-click it to open the settings.

| Mode | Default hotkey |
|---|---|
| Screen | Ctrl+Alt+M |
| Window | Ctrl+Alt+W |
| Region | Ctrl+Alt+R |

Press a hotkey to start recording and press it again to stop and save. Hotkeys, the save location and other options can be changed in the settings.

## Configuration file

Settings are saved in `recwren.ini`, in the same folder as the exe.

The display language follows Windows: Simplified Chinese on Chinese systems, English otherwise. To fix the language, set `lang` under `[ui]` to `zh` or `en` and restart Recwren.

## Command line

```
recwren record desktop --seconds 10   record the screen for 10 seconds
recwren help                          list all commands
```

## Known limitations

- In window mode, moving the window back and forth between monitors increases video memory use until the recording ends
- When recording the screen or a region, changing the screen resolution mid-recording garbles the picture

## Building from source

Install Rust and Visual Studio Build Tools, then run `cargo build --release`.

## License

[MIT](LICENSE)
