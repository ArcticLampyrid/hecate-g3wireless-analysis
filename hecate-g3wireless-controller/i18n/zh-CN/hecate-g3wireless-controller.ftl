# HECATE G3 Wireless controller — Simplified Chinese.
#
# Must define exactly the messages and attributes of the en-US catalog.

## Shared fragments

list-separator = ；
dot-separator = {" · "}
battery-percent = { $percent }%
size-bytes = { $kib } KB（{ $bytes } 字节）

## Language selector (endonyms are identical in every catalog)

language-system = 自动（跟随系统）
language-en-us = English
language-zh-cn = 简体中文

## Devices

device-kind-usb-headset = USB 有线耳机
device-kind-usb-dongle = 2.4G 无线接收器
device-kind-bluetooth = 蓝牙无线耳机
device-kind-uboot = 固件升级模式

device-name-usb-headset = HECATE G3 无线版
device-name-usb-dongle = HECATE G3 接收器
device-name-bluetooth = HECATE G3无线版
device-name-uboot = Jieli UBOOT

device-identity-serial = 序列号: { $serial }
device-identity-no-serial = 序列号: 无
device-identity-mac = MAC: { $mac }
device-header-title = { $name } — { $kind }

device-status-connected = 已连接
device-status-needs-quirk = 需要兼容配置
device-status-paired-disconnected = 已配对（未连接）
device-status-connectable = 可连接
device-status-awaiting-flash = 等待刷写
device-status-no-response = 无响应
device-status-disconnected = 已断开
device-status-headset-connected = 耳机已连接
device-status-headset-disconnected = 耳机未连接
device-status-headset-unknown = 耳机状态未知

uboot-none = 未检测到
uboot-ready = 已就绪
uboot-ambiguous = 检测到 { $count } 台升级模式设备，请在左侧选择

## Exclusive hardware operations (used inside sentences)

exclusive-op-flash = 固件刷写
exclusive-op-uboot-handoff = 进入升级模式
exclusive-op-quirk-reset = USB 兼容修复
exclusive-op-hid-command = 模式切换/配对/重置
exclusive-op-bt-command = 蓝牙模式切换/配对/重置
exclusive-op-coordinated-binding = 耳机与接收器一起配对

## Sound values

scene-mode-music = 音乐模式
scene-mode-game = 游戏模式
eq-preset-pop = 流行
eq-preset-classical = 古典
eq-preset-rock = 摇滚
eq-preset-custom = 自定义均衡器
eq-band-100 = 100 Hz 低频
eq-band-500 = 500 Hz 中低频
eq-band-2000 = 2 kHz 中高频
eq-band-8000 = 8 kHz 高频
eq-gain = 增益: { $gain } dB
eq-q = Q 值: { $q }
prompt-volume-level = 音量: { $level } / { $max }
auto-off-option =
    { $minutes ->
        [0] 关闭
       *[other] { $minutes } 分钟
    }
auto-off-badge =
    { $minutes ->
        [0] 已关闭自动关机
       *[other] { $minutes } 分钟后自动关机
    }

## Operations, as named in status messages

action-switch-mode =
    { $mode ->
        [bluetooth] 将耳机切换至蓝牙模式
        [usb] 将耳机切换至 USB 模式
       *[wireless] 将耳机切换至 2.4G 模式
    }
action-headset-pairing = 让耳机进入 2.4G 配对
action-coordinated-pairing = 配对耳机与接收器
action-clear-bt = 清除耳机的蓝牙配对记录
action-headset-factory-reset = 将耳机恢复出厂设置
action-headset-enter-uboot = 让耳机进入升级模式
action-dongle-pairing = 让接收器进入配对
action-dongle-reset = 重置接收器
action-dongle-enter-uboot = 让接收器进入升级模式
action-bt-repair = 让耳机重新进入蓝牙配对
action-bt-disconnect = 断开蓝牙连接
action-bt-reset = 重置耳机
action-bt-power-off = 关闭耳机电源
action-flash = 刷写固件
action-refresh-headset = 刷新耳机状态
action-refresh-dongle = 刷新接收器状态
action-refresh-bluetooth = 刷新蓝牙耳机状态
action-sound-prompt =
    { $profile ->
        [game] 触发游戏模式提示音
       *[music] 触发音乐模式提示音
    }
action-onboard-eq =
    { $enabled ->
        [on] 开启板载 EQ
       *[off] 关闭板载 EQ
    }
action-prompt-volume = 设置提示音音量
action-auto-off = 设置自动关机
action-rename = 修改设备名称
action-scene-mode = 设置音效模式
action-eq-preset = 设置均衡器预设
action-apply-custom-eq = 应用自定义均衡器
action-reset-custom-eq = 恢复自定义均衡器默认值
action-apply-quirk = 立即修复
action-install-quirk = 写入永久配置

## Status line

status-ready = 就绪
status-cancelled = 操作已取消
status-scanning-devices = 正在检测设备…
status-scanning-bluetooth = 正在扫描蓝牙设备…
status-in-progress = 正在{ $action }…
status-quirk-applying = 正在写入 USB 兼容参数与设备访问权限并重置设备（可能需要管理员授权）…
status-quirk-installing = 正在写入永久配置（可能需要管理员授权）…
status-waiting-uboot = 等待设备进入升级模式…
status-flash-running = 固件刷写进行中，请勿断开设备或关闭窗口
status-failed = { $action }失败：{ $error }
status-discovery-none = 扫描完成：未检测到设备
status-discovery-found = 扫描完成：{ $devices }
status-discovery-entry = { $kind } { $count }
status-with-errors = { $summary }；{ $errors }
status-close-blocked = { $operation }进行中，请勿关闭窗口！
status-close-blocked-flash = 固件升级进行中，请勿关闭窗口！
status-no-firmware-selected = 未选择固件文件
status-firmware-rejected = 固件校验失败：{ $verdict }
status-pairing-started = { $headset }；{ $dongle }；配对完成后请刷新接收器状态

discovery-error-usb = USB 设备检测失败
discovery-error-uboot = 升级模式设备检测失败
discovery-error-bluetooth = 蓝牙设备检测失败
discovery-error-ble = 蓝牙扫描失败

delivery-sent = { $action }：指令已发送
delivery-no-reply = { $action }：设备未应答，操作可能已执行，请刷新状态核对，不要重复操作
delivery-write-failed = { $action }：发送失败，请重新连接设备后刷新状态核对
pairing-target-headset = 耳机
pairing-target-dongle = 接收器

success-headset-refreshed = 耳机状态已刷新
success-dongle-refreshed =
    { $linked ->
        [yes] 接收器与耳机状态已刷新
       *[no] 接收器状态已刷新（耳机未连接）
    }
success-bluetooth-refreshed = 蓝牙耳机状态已刷新
success-sound-prompt =
    { $profile ->
        [game] 已触发游戏模式提示音（不切换板载 EQ）
       *[music] 已触发音乐模式提示音（不切换板载 EQ）
    }
success-onboard-eq =
    { $enabled ->
        [on] 已开启板载 EQ
       *[off] 已关闭板载 EQ
    }
success-prompt-volume = 提示音音量已设置为 { $level }
success-auto-off =
    { $minutes ->
        [0] 已关闭自动关机
       *[other] 已设置自动关机：{ $minutes } 分钟
    }
success-renamed = 设备名称已修改为「{ $name }」，重新连接蓝牙后生效
success-scene-mode = 已切换至{ $mode }
success-eq-preset = 均衡器已切换至{ $preset }
success-custom-eq-applied = 自定义均衡器已应用
success-custom-eq-reset = 自定义均衡器已恢复默认
success-link-dropped = { $action }：指令已发送，蓝牙连接已断开
success-uboot-ready = 设备已进入升级模式，可开始刷写
success-flash-completed = 固件刷写完成
success-firmware-validated = 固件校验通过：{ $source }
success-copied = 已复制到剪贴板

telemetry-field-failed = { $field }读取失败
telemetry-field-device-status = 设备状态
telemetry-field-mac = MAC 地址
telemetry-field-dongle-firmware = 接收器固件
telemetry-field-firmware-version = 固件版本
telemetry-field-battery = 电池电量
telemetry-field-device-name = 设备名称
telemetry-field-prompt-volume = 提示音音量
telemetry-field-sound-mode = 音效模式
telemetry-field-eq-preset = 均衡器预设
telemetry-field-custom-eq = 自定义均衡器
telemetry-field-auto-off = 自动关机

warning-partial-refresh =
    { $device ->
        [dongle] 接收器状态部分刷新：{ $fields }
        [bluetooth] 蓝牙耳机状态部分刷新：{ $fields }
       *[headset] 耳机状态部分刷新：{ $fields }
    }
warning-not-applied = { $action }未生效，已显示耳机当前设置
warning-custom-eq-partial = 自定义均衡器未完全生效，已显示耳机当前设置
warning-custom-eq-preset = 自定义均衡器已写入，但耳机仍在使用{ $preset }
warning-uboot-not-ready = 设备已进入升级模式，但固件尚未就绪：{ $verdict }
warning-firmware-source-changed = 固件来源在校验后已变更或尚未通过校验，已重新校验；请在校验通过后再次开始刷写
warning-copy-failed = 复制失败：{ $error }；请手动选中文本复制

## Preconditions and input checks

precondition-busy = { $operation }进行中，请等待完成后再操作
precondition-exclusive-busy = { $active }进行中，请等待完成后再执行{ $requested }
precondition-quirk-busy = 系统兼容配置进行中，请等待完成
precondition-quirk-busy-before = 系统兼容配置进行中，请等待完成后再执行{ $requested }
precondition-usb-paused = { $operation }进行中，USB 操作已暂停
precondition-device-missing = 未检测到{ $kind }，无法执行该操作
precondition-headset-not-linked = 耳机未连接到接收器，无法执行该操作
precondition-flash-in-progress = 刷写正在进行中
precondition-firmware-not-approved = 所选固件尚未通过校验
precondition-uboot-ambiguous = 检测到多台升级设备，请先在左侧选择要刷写的设备
precondition-no-flash-target = 未检测到升级模式设备，也未连接{ $kind }，无法刷写

input-unknown-confirm = 未知的确认操作 { $id }
input-unsupported-mode = 不支持的连接模式
input-unknown-sound-mode = 未知音效模式 { $value }
input-unknown-eq-preset = 未知均衡器预设 { $value }
input-unsupported-auto-off = 不支持的自动关机时长 { $minutes } 分钟
input-invalid-device-name = 设备名称不能为空，且不超过 { $limit } 字节
input-eq-gain-out-of-range = 均衡器增益 { $gain } dB 超出范围
input-firmware-path-missing = 请选择固件文件

## Errors

error-device-not-attached = 设备未连接
error-device-ambiguous = 检测到多台同类设备，请在左侧选择要操作的设备
error-device-restricted =
    { $platform ->
        [linux] 设备以受限模式连接，请在「Linux USB 兼容设置」中修复
       *[other] 设备以受限模式连接，请重新插拔设备
    }
error-device-timeout = 设备无应答
error-device-in-use = 设备正被其他程序占用，请关闭其他耳机管理软件
error-device-rejected = 设备拒绝了该操作
error-device-io = 无法与设备通信，请重新插拔后重试
error-device-protocol = 设备返回了无法识别的数据
error-setting-rejected = 设备拒绝了该设置
error-headset-timeout = 耳机无应答
error-link-lost = 蓝牙连接已断开
error-bt-connect = 无法连接耳机，请确认耳机已开机并处于蓝牙模式
error-tool-missing = 缺少系统组件 { $tool }
error-peer-not-found = 未找到耳机
error-unsupported = 当前系统不支持该操作
error-bluetooth-service = 系统蓝牙服务返回错误
error-headset-protocol = 耳机返回了无法识别的数据
error-invalid-bt-address = 蓝牙地址无效
error-ble-unavailable = 低功耗蓝牙控制仅在 Linux 上可用，请使用经典蓝牙连接
error-session-unavailable = 蓝牙会话不可用
error-uboot-inventory = 无法检测升级模式设备
error-uboot-ambiguous = 出现了 { $count } 台新的升级模式设备，请在左侧选择要刷写的设备
error-uboot-timeout = 等待设备进入升级模式超时，请重新插拔设备后重试
error-uboot-access =
    { $platform ->
        [linux] 无法打开升级模式设备，请在「Linux USB 兼容设置」中点击「立即修复」或「写入永久配置」以授予设备访问权限
       *[other] 无法打开升级模式设备，请检查设备访问权限
    }
error-flash-write = 写入过程中出错，请保持设备连接并重新开始升级
error-firmware-unreadable = 无法读取 { $path }
error-firmware-modified = { $path } 在校验后已被修改，请重新选择文件
error-quirk-unsupported = 仅 Linux 需要此设置
error-elevation-unavailable = 无法请求管理员授权（未找到 pkexec），请复制下方配置手动写入
error-authorization-cancelled = 管理员授权已取消
error-quirk-command = 执行失败，请复制下方配置手动写入

## Linux quirk panel

quirk-applied-no-devices = USB 兼容参数与设备访问权限已生效
quirk-applied-reconnected = USB 兼容参数与设备访问权限已生效，设备已重新连接
quirk-applied-restricted = USB 兼容参数已写入，但设备仍以受限模式连接，请重新插拔设备
quirk-installed-builtin = 已写入设备访问规则（立即生效）。本机内核不读取模块加载配置，请将内核启动参数加入引导配置后重启。
quirk-installed-module = 已写入设备访问规则（立即生效）和模块加载配置（重启后生效）。
quirk-ports-line = 已连接设备：{ $ports }
quirk-ports-waiting = 等待检测…
quirk-ports-none = 未检测到耳机或接收器
quirk-port =
    { $role ->
        [dongle] 接收器（端口 { $port }）
       *[headset] 耳机（端口 { $port }）
    }
quirk-port-restricted =
    { $role ->
        [dongle] 接收器（端口 { $port }，受限模式）
       *[headset] 耳机（端口 { $port }，受限模式）
    }
quirk-port-uboot = Jieli UBOOT（{ $path }）
quirk-port-separator = 、

## Firmware

firmware-source-bundled-headset = 内置耳机固件
firmware-source-bundled-dongle = 内置接收器固件
firmware-source-unset = 未选择固件文件

ufw-verdict-pending = 正在校验…
ufw-verdict-unreadable = 无法读取该文件
ufw-verdict-not-a-package = 不是有效的固件文件
ufw-verdict-unusable = 该固件文件无法用于升级
ufw-verdict-passed = 校验通过

ufw-chip = { $chip }（兼容家族：{ $families }）
ufw-families-none = 无
ufw-no-variants = 无可用镜像变体
ufw-variants = 按设备对齐自动选择：{ $variants }
ufw-variant = { $entry }（{ $alignment } 字节对齐，{ $size }）
ufw-integrity =
    { $total } 个成员，{ $verified } 个通过 CRC 校验；EOFFSET { $eoffset }；{ $params ->
        [yes] Flash 参数表已解码
       *[no] 无 params_flash.bin
    }
ufw-preparation-failed = 镜像准备失败：{ $error }
ufw-no-loader = 无匹配的 RAM Loader
ufw-loader = resources/loaders/{ $name }.bin 已内置（{ $bytes } 字节）

flash-stage-line = 当前阶段: { $stage }
flash-stage-ready = 就绪
flash-stage-preparing = 准备刷写…
flash-stage-preparing-image = 准备固件
flash-stage-entering-uboot = { $kind }进入升级模式
flash-stage-connecting = 连接升级模式设备
flash-stage-phase = { $phase }（{ $completed }/{ $total }）
flash-stage-completed = 刷写完成，设备将自动重启
flash-stage-failed = 刷写失败：{ $error }

flash-phase-discover = 识别设备
flash-phase-ram-upload = 加载升级程序
flash-phase-ram-readback = 校验升级程序
flash-phase-ram-execute = 启动升级程序
flash-phase-handshake = 建立连接
flash-phase-product-check = 核对设备型号
flash-phase-plan = 准备写入
flash-phase-program = 写入固件
flash-phase-reset = 重启设备
flash-phase-complete = 完成

flash-log-started = [开始] { $source }
flash-log-validated = [校验] { $source } — { $verdict }
flash-log-stage = [阶段] { $stage }
flash-log-completed = [完成] 已写入 { $size }，写入校验{ $verified ->
        [yes] 通过
       *[no] 未执行
    }
flash-log-failed = [失败] { $error }

## Confirmation dialog

-check-afterwards = 设备收到指令不代表操作已完成，完成后请点击「刷新状态」核对。
-pair-together-hint = 请同时让接收器进入配对，或使用「耳机与接收器一起配对」。
-clear-bt-warning = 清除后需在电脑或手机的蓝牙设置中重新配对「HECATE G3无线版」。耳机可能断开连接。

confirm-headset-switch-mode =
    { $mode ->
        [bluetooth] 确认将耳机切换至蓝牙模式？
       *[wireless] 确认将耳机切换至 2.4G 模式？
    }
    .description = 耳机将断开当前 USB 连接并切换工作模式。
    .warning =
        { $mode ->
            [bluetooth] 切换后请在电脑或手机的蓝牙设置中连接耳机。若要恢复 USB 模式，可能需要重新插拔耳机。
           *[wireless] 切换后耳机将通过 2.4G 接收器连接。若要恢复 USB 模式，可能需要重新插拔耳机。
        }
confirm-headset-pairing = 确认让耳机进入 2.4G 配对？
    .description = 耳机将开始搜索 2.4G 接收器。{ -pair-together-hint }
    .warning = { -check-afterwards }
confirm-coordinated-pairing = 确认配对耳机与接收器？
    .description = 耳机与接收器将同时进入 2.4G 配对，两者都需连接到本机。
    .warning = { -check-afterwards }配对结果以接收器页面的耳机连接状态为准。
confirm-clear-bt = 确认清除耳机的蓝牙配对记录？
    .description = 耳机保存的电脑、手机等蓝牙配对记录将被清除。
    .warning = { -clear-bt-warning }
confirm-headset-factory-reset = 确认将耳机恢复出厂设置？
    .description = 耳机的所有设置将恢复默认值。
    .warning = 耳机将断开连接并关机，需要手动重新开机。
confirm-headset-enter-uboot = 确认让耳机进入升级模式？
    .description = 耳机将断开当前连接，进入固件升级模式等待刷写。
    .warning = 升级完成或重新上电前，耳机无法播放声音，也无法进行其他设置。
confirm-dongle-pairing = 确认让接收器进入配对？
    .description = 接收器将开始搜索耳机。请同时让耳机进入 2.4G 配对，或使用「耳机与接收器一起配对」。
    .warning = { -check-afterwards }
confirm-dongle-reset = 确认重置接收器？
    .description = 接收器保存的耳机配对记录将被清除。
    .warning = 重置后需要重新配对耳机与接收器。
confirm-dongle-enter-uboot = 确认让接收器进入升级模式？
    .description = 接收器将断开当前连接，进入固件升级模式等待刷写。
    .warning = 升级完成或重新插拔前，接收器无法连接耳机。
confirm-remote-switch-mode =
    { $mode ->
        [usb] 确认将耳机切换至 USB 模式？
       *[bluetooth] 确认将耳机切换至蓝牙模式？
    }
    .description = 耳机将断开与接收器的 2.4G 连接并切换工作模式。
    .warning =
        { $mode ->
            [usb] 切换后耳机与接收器断开，请用 USB 线将耳机连接到电脑。
           *[bluetooth] 切换后耳机与接收器断开，请在电脑或手机的蓝牙设置中连接耳机。
        }
confirm-bt-switch-24g = 确认将耳机切换至 2.4G 模式？
    .description = 耳机将断开蓝牙连接并切换至 2.4G 模式。
    .warning = 切换结果以接收器页面的耳机连接状态为准。
confirm-bt-dongle-binding = 确认让耳机进入 2.4G 配对？
    .description = 耳机将断开蓝牙连接并开始搜索 2.4G 接收器。
    .warning = { -pair-together-hint }
confirm-bt-coordinated-binding = 确认配对耳机与接收器？
    .description = 耳机与接收器将同时进入 2.4G 配对，接收器需连接到本机。
    .warning = 耳机将断开蓝牙连接。{ -check-afterwards }
confirm-bt-repair = 确认让耳机重新进入蓝牙配对？
    .description = 耳机将断开当前蓝牙连接，等待新设备配对。
    .warning = 当前的蓝牙音频与控制将中断。
confirm-bt-disconnect = 确认断开蓝牙连接？
    .description = 耳机将断开与本机的蓝牙连接。
    .warning = 断开后需在系统蓝牙设置中重新连接耳机。
confirm-bt-factory-reset = 确认重置耳机？
    .description = 耳机将执行重置，当前蓝牙连接会断开。
    .warning = 重置是否清除配对记录和各项设置尚无定论；完成后请重新连接并核对设置。
confirm-bt-power-off = 确认关闭耳机电源？
    .description = 耳机将关机。
    .warning = 关机后需手动重新开机。
confirm-start-flash = 确认开始刷写固件？
    .description =
        固件：{ $source }
        大小：{ $size }
        { $route }
        写入前会核对设备型号，不匹配时自动中止。
    .warning = 刷写过程中请勿断电或拔出设备！校验通过只代表文件完整，不代表来源可信。
confirm-flash-route-uboot = 将写入当前处于升级模式的设备。
confirm-flash-route-enter = { $kind }将先进入升级模式，然后开始写入。

## File picker

file-picker-title = 选择固件文件
file-picker-firmware = 固件文件
file-picker-all = 所有文件

## Command line

cli-device-count = { $count } 台设备
cli-battery = 电量 { $battery }
cli-descriptor-unverified = 厂商 HID 描述符未验证；参见 --quirk-status
cli-warning = 警告：{ $message }
cli-ufw-valid = 有效
cli-ufw-chip = 芯片
cli-ufw-size = 镜像大小
cli-ufw-images = 镜像
cli-ufw-integrity = 完整性
cli-ufw-loaders = 加载程序
cli-ufw-entries = 成员

## Window texts (the Slint `Texts` global)

ui-app-title = HECATE G3 无线耳机控制器
ui-quirk-view-title = Linux USB 兼容设置
ui-no-device-selected = 未选择设备
ui-quirk-banner-title = Linux USB 兼容参数尚未生效
ui-quirk-banner-message = 设备可能以受限模式连接，导致部分功能不可用。打开兼容设置可一键修复，无需拔插设备。
ui-quirk-banner-action = 前往修复
ui-welcome-title = 欢迎使用 HECATE G3 无线耳机控制器
ui-welcome-subtitle = 插入耳机、2.4G 接收器或连接蓝牙后，设备会显示在左侧列表。
ui-welcome-body =
    三种连接方式可以同时使用，并在左侧随时切换：
    • USB 有线耳机：查看状态、调节音效与提示音。
    • 2.4G 接收器：无需耳机开机即可查询接收器，并远程控制已连接的耳机。
    • 蓝牙耳机：读取并调节音效、均衡器与自动关机。
ui-detecting = 检测中…
ui-refresh-devices = 刷新设备
ui-open-quirk-settings = 打开 Linux USB 兼容设置

ui-brand = HECATE G3 控制器
ui-theme-light = 浅色
ui-theme-dark = 深色
ui-language = 语言
ui-scanning = 扫描中…
ui-scan-bluetooth = 扫描蓝牙
ui-device-list = 设备列表
ui-no-devices-title = 暂未检测到设备
ui-no-devices-hint = 连接耳机、2.4G 接收器或蓝牙耳机后，点击「刷新设备」重新检测。
ui-quirk-active-summary = USB 兼容参数已生效
ui-quirk-needs-fix-summary = 需要修复 USB 兼容参数
ui-badge-ok = 正常
ui-badge-needs-fix = 需修复

ui-prompt-volume = 提示音音量
ui-mute = 静音
ui-default-volume = 默认
ui-auto-off = 自动关机
ui-confirm-execute = 确认执行
ui-cancel = 取消
ui-confirm-high-risk = 高风险操作确认
ui-confirm-badge = 操作确认
ui-confirm-banner-title = 操作前请确认

ui-device-status = 设备状态
ui-serial-number = 序列号
ui-firmware-version = 固件版本
ui-battery-level = 电池电量
ui-headset-mac = 耳机 MAC 地址
ui-working = 执行中…
ui-refresh-status = 刷新状态
ui-sound-settings = 音效设置
ui-onboard-eq-title = 板载 EQ 开关
ui-onboard-eq-description = 开启或旁路耳机内置硬件 EQ（预设模式由耳机物理按键或蓝牙设定）。使用 THX、PipeWire 或系统均衡器时可关闭板载 EQ，避免双重音效叠加。
ui-onboard-eq-on = 开启板载 EQ
ui-onboard-eq-off = 关闭板载 EQ
ui-sound-prompt-title = 触发音效提示音（不实际切换）
ui-sound-prompt-description = 仅播报语音提示，不会切换或开启板载 EQ（官方驱动用于配合电脑端软件音效播报提示音）。
ui-music-prompt = 音乐模式提示音
ui-game-prompt = 游戏模式提示音
ui-general-settings = 通用设置
ui-connection-maintenance = 连接与维护
ui-connection-mode = 连接模式
ui-switch-to-24g = 切换至 2.4G 模式
ui-switch-to-bluetooth = 切换至蓝牙模式
ui-switch-to-usb = 切换至 USB 模式
ui-pairing-24g = 2.4G 配对
ui-headset-24g-pairing = 耳机进入 2.4G 配对
ui-pair-together = 耳机与接收器一起配对
ui-maintenance = 维护
ui-clear-bt-pairings = 清除耳机蓝牙配对记录
ui-factory-reset = 恢复出厂设置
ui-headset-enter-uboot = 耳机进入升级模式

ui-status-connected = { device-status-connected }
ui-status-needs-quirk = { device-status-needs-quirk }
ui-linked-headset = 已连接耳机
ui-not-connected = 未连接
ui-headset-not-linked-title = 耳机未连接到接收器
ui-headset-not-linked-message = 请开机并将耳机切换到 2.4G 模式，然后刷新状态。接收器的设置与维护不受影响。
ui-headset-connection-mode = 耳机连接模式
ui-dongle-pairing = 接收器进入配对
ui-reset-dongle = 重置接收器
ui-dongle-enter-uboot = 接收器进入升级模式

ui-headset-not-connected = 耳机未连接
ui-bt-connecting = 正在连接耳机，请稍候…
ui-bt-connect-hint = 请确认耳机已开机并处于蓝牙模式，然后刷新状态。
ui-device-name = 设备名称
ui-device-name-placeholder = 输入新的设备名称
ui-save-name = 保存名称
ui-rename-hint = 修改后需重新连接蓝牙才能生效。
ui-sound-and-eq = 音效与均衡器
ui-sound-mode = 音效模式
ui-music-mode = { scene-mode-music }
ui-music-mode-description = 适合日常音乐与视频
ui-game-mode = { scene-mode-game }
ui-game-mode-description = 强化脚步方向与空间定位
ui-eq-preset = 均衡器预设
ui-eq-pop = { eq-preset-pop }
ui-eq-pop-description = 突出人声与低频弹性
ui-eq-classical = { eq-preset-classical }
ui-eq-classical-description = 宽广声场与器乐分离度
ui-eq-rock = { eq-preset-rock }
ui-eq-rock-description = 强化低频冲击与高频瞬态
ui-eq-custom = { eq-preset-custom }
ui-eq-custom-description = 使用下方四个频段
ui-restore-defaults = 恢复默认
ui-re-pair-bluetooth = 重新进入蓝牙配对
ui-disconnect-bluetooth = 断开蓝牙连接
ui-power-off = 关闭耳机电源
ui-reset-headset = 重置耳机

ui-fw-select-title = 选择升级设备与固件
ui-fw-target = 升级设备
ui-fw-target-headset = 耳机
ui-fw-target-headset-description = 升级耳机本体的固件
ui-fw-target-dongle = 2.4G 接收器
ui-fw-target-dongle-description = 升级 2.4G 接收器的固件
ui-fw-source = 固件来源
ui-fw-bundled = 使用内置固件包
ui-fw-bundled-headset = 使用随程序提供的耳机固件
ui-fw-bundled-dongle = 使用随程序提供的接收器固件
ui-fw-local = 选择本地固件文件
ui-fw-local-description = 从本机选择固件文件
ui-fw-path-placeholder = 固件文件路径
ui-browse = 浏览…
ui-fw-status-title = 固件与设备状态
ui-fw-size = 固件大小
ui-fw-verdict = 校验结果
ui-fw-update-device = 升级设备
ui-fw-start-title = 开始升级
ui-fw-flashing-warning = 正在写入固件，请勿断开 USB 连接！
ui-fw-before-update = 升级前请确认
ui-fw-flash-note = 刷写过程中请保持 USB 线连接稳定。完成后设备会自动重启并恢复正常模式。
ui-fw-start-flash = 开始刷写固件
ui-fw-log = 升级日志

ui-copy = 复制
ui-quirk-status-title = USB 兼容状态
ui-quirk-all-ok = 兼容设置已生效
ui-quirk-needs-fix = 需要修复
ui-quirk-headset = 耳机兼容设置
ui-quirk-dongle = 接收器兼容设置
ui-quirk-active = 已生效
ui-quirk-inactive = 未生效
ui-quirk-recognition = 设备识别
ui-quirk-recognition-ok = 正常
ui-quirk-restricted = 受限模式
ui-quirk-result = 操作结果
ui-quirk-rescan = 重新检测
ui-quirk-fix-now = 立即修复
ui-quirk-fix-now-description = 写入 USB 兼容参数、配置设备访问权限并重置已连接的设备，立即生效。
ui-requires-admin = 需要管理员授权
ui-quirk-persistent-title = 永久配置
ui-quirk-persistent-description = 以下两项作用不同，互不替代，建议都配置。
ui-quirk-access-title = 1. 设备访问权限
ui-quirk-access-description = 允许普通用户直接访问耳机、接收器和升级模式设备，无需每次使用管理员权限。
ui-quirk-udev-title = 设备访问规则 — /etc/udev/rules.d/70-hecate-g3.rules
ui-copy-rule = 复制规则
ui-quirk-param-title = 2. USB 兼容参数
ui-quirk-param-description = 让设备每次插入时都以完整功能连接。以下两种写法作用相同，取决于内核加载 USB 核心模块的方式，只需使用适用于本机的一种。
ui-quirk-modprobe-title = 模块加载配置 — /etc/modprobe.d/hecate-g3.conf
ui-copy-config = 复制配置
ui-quirk-cmdline-title = 内核启动参数 — 加入引导配置后重启
ui-copy-parameter = 复制参数
ui-fits-here = 适用于本机
ui-not-applicable-here = 本机不适用
ui-not-needed-here = 本机不需要
ui-quirk-install = 写入永久配置
