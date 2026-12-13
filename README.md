# Comet 串口工作台

Windows 桌面串口控制台，界面用 GPUI 绘制，串口放在可单独结束的子进程里。

在仓库根目录执行 `cargo build --release --workspace --bins`。产物是 `target/release/comet-studio.exe` 和旁边的 `target/release/comet-serial-worker.exe`。两个文件要放在同一目录，双击 `comet-studio.exe` 打开。

已打包的一份在 `release/gpui/`。
