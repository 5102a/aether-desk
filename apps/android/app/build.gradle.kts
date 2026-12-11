plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.kotlin.plugin.serialization")
}

val licenseAssets = layout.buildDirectory.dir("generated/license-assets")
val stageLicenseAssets by tasks.registering(Sync::class) {
    from(rootProject.file("../..")) {
        include("LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.txt")
        into("licenses")
    }
    into(licenseAssets)
}

android {
    namespace = "com.aetherdesk"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.aetherdesk"
        minSdk = 26
        targetSdk = 35
        versionCode = 51
        versionName = "0.5.1"

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    signingConfigs {
        create("release") {
            val ksPath = System.getenv("ANDROID_KEYSTORE_PATH")
            if (!ksPath.isNullOrBlank() && file(ksPath).exists()) {
                storeFile = file(ksPath)
                storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD") ?: ""
                keyAlias = System.getenv("ANDROID_KEY_ALIAS") ?: ""
                keyPassword = System.getenv("ANDROID_KEY_PASSWORD") ?: ""
            }
        }
    }

    buildTypes {
        release {
            val relCfg = signingConfigs.getByName("release")
            // Never silently fall back to the debug keystore for release builds.
            // When ANDROID_KEYSTORE_PATH is unset, emit app-release-unsigned.apk instead.
            signingConfig = if (relCfg.storeFile != null) relCfg else null
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        compose = true
        buildConfig = true
    }

    sourceSets["main"].assets.srcDir(licenseAssets)

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
        resources {
            merges += "/META-INF/{AL2.0,LGPL2.1,LICENSE,LICENSE.txt,LICENSE.md,NOTICE,NOTICE.txt,NOTICE.md}"
        }
    }
}

tasks.named("preBuild") {
    dependsOn(stageLicenseAssets)
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.04.01")
    implementation(composeBom)

    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-runtime-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
    implementation("androidx.graphics:graphics-path:1.0.1")
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-graphics")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")

    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.7.3")

    // UniFFI native Rust FFI bridge (JNA 5.17.0 ships 16 KB page-size & RELRO aligned libjnidispatch.so)
    implementation("net.java.dev.jna:jna:5.17.0@aar")

    // Native CameraX + pure-Java ZXing Core (ZERO native .so libs -> 100% Android 17 16 KB safe!)
    val cameraXVersion = "1.4.2"
    implementation("androidx.camera:camera-core:$cameraXVersion")
    implementation("androidx.camera:camera-camera2:$cameraXVersion")
    implementation("androidx.camera:camera-lifecycle:$cameraXVersion")
    implementation("androidx.camera:camera-view:$cameraXVersion")
    implementation("com.google.zxing:core:3.5.3")
}
