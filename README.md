<img width="1823" height="1123" alt="image" src="https://github.com/user-attachments/assets/24e497f6-dcdb-404a-9de2-2fd87dfd6530" />

### 打包 Windows 版本

在项目根目录使用 Node.js 22.12.0 或更高版本，依次执行 `npm ci` 和 `npm run dist`。打包完成后，`release` 目录会生成 `Comet-Serial-Studio-Portable-*.exe`（免安装版）和 `Comet-Serial-Studio-Setup-*.exe`（安装版）。

只需要生成免安装、双击即用的 exe 时，执行 `npm run dist:portable`，产物为 `release/Comet-Serial-Studio-Portable-<版本>-x64.exe`，可直接复制到其他 Windows 电脑运行，无需安装。

Windows 版的 serialport 和 koffi 使用依赖包附带的预编译文件。项目安装和打包均无需重新编译这两个模块，Windows 安装包只携带目标架构的预编译文件。

需要通过镜像下载 Electron 或打包工具时，在同一个 PowerShell 窗口中先设置以下变量，再运行安装或打包命令。

```powershell
$env:ELECTRON_MIRROR = 'https://npmmirror.com/mirrors/electron/'
$env:ELECTRON_BUILDER_BINARIES_MIRROR = 'https://npmmirror.com/mirrors/electron-builder-binaries/'
```

如果 npm 提示用户级 `allow-scripts` 被项目的 `allowScripts` 覆盖，可在项目根目录运行 `npm install --userconfig .\.npmrc`。此命令仅在本次安装中使用项目的 npm 配置作为用户配置。

### 串口重连

多个会话可以同时连接不同串口；同一个串口不能被多个会话重复连接。多个配置可以保存为同一端口，连接标记只显示在当前持有连接的会话上。单击设备栏中未连接的配置会在中间打开设置，点击「连接端口」后才尝试连接。顶部会话标签保持原来的外观和单击切换行为；在标签上点右键可选择向上 / 下 / 左 / 右分栏。分栏后每块区域以卡片式窗口呈现（圆角、描边、间距与阴影），卡片顶部带有该串口自己的文本 / HEX 切换、RX / TX / SYS 过滤、时间戳、自动滚动，以及发送测试帧、复制、导出、清空和连接设置按钮；卡片底部带有独立的发送面板（发送选项与快捷指令只作用于该串口）。单会话时保持原来的整块日志布局和顶部、底部工具栏。单击某个分栏可切换发送目标；分栏标题栏的 × 只关闭该分栏，不会关闭会话或断开串口。标签的 × 仍然关闭会话。「保存到设备栏」仅保存配置。

连接和断开完成前，连接按钮会暂时禁用。串口操作超时后，应用会请求终止串口进程，确认退出后重试会使用新进程。如果 Windows 驱动仍卡在原生请求中，可能需要重新初始化串口设备。刷新端口显示的是系统枚举结果，串口被占用时也可能出现在列表中。

运行 `npm run build` 后，可用 `npx electron scripts/serial-reconnect-test.js` 验证超时恢复和连续重连。设置 `COMET_TEST_PORT`（例如 `COM3`）可用实机执行连续重连测试。
### 串口中文乱码

「接收编码」默认自动识别。带 BOM 的 UTF-8 和 UTF-16 优先按 BOM 解码，无 BOM 时识别有明显字节特征的 UTF-16，其余文本先尝试严格 UTF-8，再尝试 GB18030（兼容 GBK / GB2312）。同一段字节可能同时符合多种编码。已知设备编码时，可以在连接设置中明确选择，也支持 Big5、Shift_JIS 和 Windows-1252。更改后重新连接生效。

整行无法解码时，会在 UTF-8 与 GB18030 中选能恢复最多字符的一种，只把无法解码的字节显示为 `\xNN`，可用 HEX 视图核对。单个坏字节（线路噪声、丢字节或设备输出被中断）不会再让整行中文变成 `\xNN`。接收编码只影响文本日志。运行 `npm run build` 和 `node scripts/smoke-test.js` 验证解码、拆包和混合帧。

Windows 上可以用 `node scripts/verify-win32-read.js` 检查读取的字节完整性。它通过命名管道模拟设备连续输出，断言收到的字节与写入的完全一致，并验证中文行和下一次读取不会丢字节。测试不需要连接串口设备。

日志按 `\n` / `\r\n` 换行；单独的 `\r` 用于覆盖尚未完成的当前行，适合显示设备进度，不会清除已经完成的日志行。
