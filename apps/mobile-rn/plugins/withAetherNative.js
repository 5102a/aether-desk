const fs = require("node:fs");
const path = require("node:path");
const {
  withAppBuildGradle,
  withDangerousMod,
  withMainActivity,
  withMainApplication,
  withSettingsGradle,
} = require("expo/config-plugins");

const LIGHT_STYLES_XML = `<resources xmlns:tools="http://schemas.android.com/tools">
  <style name="AppTheme" parent="Theme.AppCompat.DayNight.NoActionBar">
    <item name="android:editTextBackground">@drawable/rn_edit_text_material</item>
    <item name="colorPrimary">@color/colorPrimary</item>
    <item name="android:statusBarColor">@android:color/transparent</item>
    <item name="android:navigationBarColor">@android:color/transparent</item>
    <item name="android:windowLightStatusBar">true</item>
    <item name="android:windowLightNavigationBar" tools:targetApi="27">true</item>
    <item name="android:enforceStatusBarContrast" tools:targetApi="29">false</item>
    <item name="android:enforceNavigationBarContrast" tools:targetApi="29">false</item>
  </style>
  <style name="Theme.App.SplashScreen" parent="AppTheme">
    <item name="android:windowBackground">@drawable/splashscreen_logo</item>
  </style>
</resources>
`;

const NIGHT_STYLES_XML = `<resources xmlns:tools="http://schemas.android.com/tools">
  <style name="AppTheme" parent="Theme.AppCompat.DayNight.NoActionBar">
    <item name="android:editTextBackground">@drawable/rn_edit_text_material</item>
    <item name="colorPrimary">@color/colorPrimary</item>
    <item name="android:statusBarColor">@android:color/transparent</item>
    <item name="android:navigationBarColor">@android:color/transparent</item>
    <item name="android:windowLightStatusBar">false</item>
    <item name="android:windowLightNavigationBar" tools:targetApi="27">false</item>
    <item name="android:enforceStatusBarContrast" tools:targetApi="29">false</item>
    <item name="android:enforceNavigationBarContrast" tools:targetApi="29">false</item>
  </style>
</resources>
`;

/**
 * Expo Config Plugin wiring the local `:aether-native` Android library module (which compiles
 * `apps/android/aether-client-sdk` Rust UniFFI bindings + 16KB-aligned `libaether_mobile_ffi.so`
 * and exposes `AetherNativeModule` + `AetherVideoSurfaceView`), production release signing, and
 * edge-to-edge Light/Dark system-bar contrast styles into generated Android projects.
 */
function withAetherNative(config) {
  let next = withSettingsGradle(config, (cfg) => {
    if (!cfg.modResults.contents.includes("include ':aether-native'")) {
      cfg.modResults.contents = cfg.modResults.contents.replace(
        "include ':app'",
        "include ':app'\ninclude ':aether-native'\nproject(':aether-native').projectDir = new File(rootProject.projectDir, '../native-android/aether-native/android')",
      );
    }
    return cfg;
  });

  next = withAppBuildGradle(next, (cfg) => {
    let contents = cfg.modResults.contents;
    contents = contents.replace(
      /minSdkVersion\s+rootProject\.ext\.minSdkVersion/g,
      "minSdkVersion 26",
    );
    if (!contents.includes("ANDROID_KEYSTORE_PATH")) {
      contents = contents.replace(
        /signingConfigs\s*\{/,
        `signingConfigs {
        release {
            def ksPath = System.getenv('ANDROID_KEYSTORE_PATH')
            if (ksPath != null && !ksPath.trim().isEmpty() && file(ksPath).exists()) {
                storeFile file(ksPath)
                storePassword System.getenv('ANDROID_KEYSTORE_PASSWORD') ?: ''
                keyAlias System.getenv('ANDROID_KEY_ALIAS') ?: ''
                keyPassword System.getenv('ANDROID_KEY_PASSWORD') ?: ''
            }
        }`,
      );
      contents = contents.replace(
        /(buildTypes\s*\{[\s\S]*?\brelease\s*\{[\s\S]*?)signingConfig\s+signingConfigs\.debug/,
        `$1def hasReleaseKeystore = signingConfigs.release.storeFile != null
            // Never silently fall back to the debug keystore under CI.
            signingConfig hasReleaseKeystore ? signingConfigs.release : (System.getenv('CI') ? null : signingConfigs.debug)`,
      );
    }
    if (!contents.includes("implementation project(':aether-native')")) {
      contents = contents.replace(
        "dependencies {",
        "dependencies {\n    implementation project(':aether-native')",
      );
    }
    cfg.modResults.contents = contents;
    return cfg;
  });

  next = withMainActivity(next, (cfg) => {
    let contents = cfg.modResults.contents;
    // React Native 0.89+ removed `DefaultNewArchitectureEntryPoint.fabricEnabled` (New Arch is always on).
    contents = contents.replace(
      /^import com\.facebook\.react\.defaults\.DefaultNewArchitectureEntryPoint\.fabricEnabled\r?\n/m,
      "",
    );
    contents = contents.replace(/(mainComponentName),\s*\r?\n\s*fabricEnabled\b/g, "$1");
    cfg.modResults.contents = contents;
    return cfg;
  });

  next = withMainApplication(next, (cfg) => {
    let contents = cfg.modResults.contents;
    if (!contents.includes("import com.aetherdesk.rn.AetherNativePackage")) {
      contents = contents.replace(
        "import expo.modules.ApplicationLifecycleDispatcher",
        "import com.aetherdesk.rn.AetherNativePackage\nimport expo.modules.ApplicationLifecycleDispatcher",
      );
    }
    if (!contents.includes("add(AetherNativePackage())")) {
      contents = contents.replace(
        "PackageList(this).packages.apply {",
        "PackageList(this).packages.apply {\n              add(AetherNativePackage())",
      );
    }
    cfg.modResults.contents = contents;
    return cfg;
  });

  next = withDangerousMod(next, [
    "android",
    async (cfg) => {
      const resRoot = path.join(cfg.modRequest.platformProjectRoot, "app", "src", "main", "res");
      const lightDir = path.join(resRoot, "values");
      const nightDir = path.join(resRoot, "values-night");
      fs.mkdirSync(lightDir, { recursive: true });
      fs.mkdirSync(nightDir, { recursive: true });
      fs.writeFileSync(path.join(lightDir, "styles.xml"), LIGHT_STYLES_XML, "utf8");
      fs.writeFileSync(path.join(nightDir, "styles.xml"), NIGHT_STYLES_XML, "utf8");
      return cfg;
    },
  ]);

  return next;
}

module.exports = withAetherNative;
