# AetherDesk Android SDK 0.8.4 — 自包含 Maven 仓库

本目录是 `com.aetherdesk:aether-client-sdk:0.8.4` 的仓库内自包含 Maven 仓库，供没有本机 `mavenLocal` 的托管 runner、Spatial Workbench 及其他外部消费者直接通过 HTTPS 或本地路径解析，无需访问发布在旧 tag 上的历史制品。

## 制品

版本目录：`com/aetherdesk/aether-client-sdk/0.8.4/`

| 文件 | 说明 |
| --- | --- |
| `aether-client-sdk-0.8.4.aar` | arm64-v8a Release AAR（含 `jni/arm64-v8a/libaether_mobile_ffi.so`） |
| `aether-client-sdk-0.8.4.pom` | Maven POM |
| `aether-client-sdk-0.8.4.module` | Gradle Module Metadata（含 AAR/sources 的 SHA-256 与 SHA-512） |
| `aether-client-sdk-0.8.4-sources.jar` | Kotlin/Java 源码包 |
| `SHA256SUMS.txt` | 上述四个文件的 SHA-256 校验清单 |

SDK 约定：`minSdk 26`、`compileSdk 35`、Java/Kotlin 11（应用侧编译使用 JDK 17）、`arm64-v8a`，且**零 `androidx.compose.*` 依赖**。传递依赖为 JNA 5.17.0（`aar`）、`kotlinx-coroutines-android 1.9.0`、`kotlin-stdlib 2.0.21` 与 `androidx.annotation 1.8.2`。

## 托管 runner / 外部仓库获取

PR 合并前可用固定提交 SHA 的 raw URL（分支合并后推荐 `main`）：

```kotlin
// settings.gradle.kts / dependencyResolutionManagement
repositories {
    maven {
        url = uri("https://raw.githubusercontent.com/5102a/aether-desk/<commit-sha>/sdk/android/maven")
    }
}

dependencies {
    implementation("com.aetherdesk:aether-client-sdk:0.8.4")
}
```

合并到 `main` 后把 `<commit-sha>` 替换为 `main`：

```kotlin
maven { url = uri("https://raw.githubusercontent.com/5102a/aether-desk/main/sdk/android/maven") }
```

也可以用任意静态文件服务或本地路径挂载本目录；Gradle 按 `com/aetherdesk/aether-client-sdk/0.8.4/` 相对路径获取 AAR、POM、module 与 sources。

## 校验

下载四个文件及 `SHA256SUMS.txt` 后，在版本目录内校验：

```sh
sha256sum -c SHA256SUMS.txt
```

Windows PowerShell：

```powershell
Get-FileHash -Algorithm SHA256 .\aether-client-sdk-0.8.4.aar
Get-Content .\SHA256SUMS.txt
```

校验时应核对：

1. `SHA256SUMS.txt` 中四个摘要与本目录文件一致；
2. `aether-client-sdk-0.8.4.module` 中 AAR 的 `sha256` 与 AAR 实际摘要一致；
3. 解包 AAR 后存在 `jni/arm64-v8a/libaether_mobile_ffi.so`，且 POM/module 中不出现 `androidx.compose`。

本目录记录的是本工作树从 main 基线源码构建的制品；旧 GitHub tag/release `sdk-v0.8.4` 与 `sdk-v0.8.4-canary.26` 的 AAR 摘要不同（缺少 POM/module/sources），不要混用。
