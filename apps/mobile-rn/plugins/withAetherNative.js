const {
  withAppBuildGradle,
  withMainApplication,
  withSettingsGradle,
} = require("expo/config-plugins");

/**
 * Expo Config Plugin wiring the local `:aether-native` Android library module (which compiles
 * `apps/android/aether-client-sdk` Rust UniFFI bindings + 16KB-aligned `libaether_mobile_ffi.so`
 * and exposes `AetherNativeModule` + `AetherVideoSurfaceView`) into generated Android projects.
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
    if (!contents.includes("implementation project(':aether-native')")) {
      contents = contents.replace(
        "dependencies {",
        "dependencies {\n    implementation project(':aether-native')",
      );
    }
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

  return next;
}

module.exports = withAetherNative;
