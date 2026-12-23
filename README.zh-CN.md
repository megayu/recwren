# Recwren

[English](README.md) | 简体中文

小巧的 Windows 录屏工具。单个 exe，免安装，常驻托盘，按快捷键开始和停止录制，保存为 MP4。

## 功能

- **三种录制方式**：整个屏幕、单个窗口、自己框选的区域
- **按键显示**：把按下的键画进视频，位置、大小、颜色可调
- **鼠标点击**：点击处显示一个小圈
- **隐藏任务栏**：录屏幕时可以不录任务栏
- **声音**：可录系统声音和麦克风
- **画质和帧率**：三档文件大小，30 或 60 fps
- **占用少**：使用显卡硬件编码，空闲时几乎不占 CPU 和内存

![设置窗口：按键与鼠标](.github/assets/settings.png)

## 下载

在 [Releases](https://github.com/megayu/recwren/releases/latest) 下载 `recwren.exe`，直接运行。

系统要求：Windows 10 2004 及以上，64 位。

exe 没有数字签名，Windows 可能提示“已保护你的电脑”，点“更多信息”→“仍要运行”即可。

## 使用

运行后在托盘显示图标，双击图标打开设置。

| 录制方式 | 默认快捷键 |
|---|---|
| 屏幕 | Ctrl+Alt+M |
| 窗口 | Ctrl+Alt+W |
| 区域 | Ctrl+Alt+R |

按快捷键开始录制，再按一次停止并保存。快捷键、保存位置和其他选项都可以在设置中修改。

## 配置文件

设置保存在 exe 同一文件夹的 `recwren.ini` 中。

界面语言默认跟随 Windows：中文系统显示简体中文，其他显示英文。要固定语言，把 `[ui]` 下的 `lang` 改成 `zh` 或 `en`，重启 Recwren 后生效。

## 命令行

```
recwren record desktop --seconds 10   录制屏幕 10 秒
recwren help                          查看全部命令
```

## 已知限制

- 窗口模式下，窗口在多块屏幕之间来回拖动时，显存占用会增加，录制结束后释放
- 录屏幕或区域时，如果中途改变屏幕分辨率，画面会出错

## 从源码构建

需要 Rust 和 Visual Studio Build Tools，然后运行 `cargo build --release`。

## 许可证

[MIT](LICENSE)
