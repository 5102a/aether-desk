plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
    id("maven-publish")
}

val sdkGroup = "com.aetherdesk"
val sdkArtifactId = "aether-client-sdk"
val sdkVersion = "0.6.0"

android {
    namespace = "com.aetherdesk.sdk"
    compileSdk = 35

    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")

        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
        debug {
            isMinifyEnabled = false
        }
    }

    // Target Java/Kotlin 11 bytecode so both Java 11 consumers (e.g. PICO Spatial SDK)
    // and Java 17 consumers (apps/android:app) can depend on this AAR without mismatch.
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }

    kotlinOptions {
        jvmTarget = "11"
    }

    publishing {
        singleVariant("release") {
            withSourcesJar()
        }
    }
}

dependencies {
    // Pure non-UI Android client SDK: ZERO androidx.compose.* dependencies so it can be
    // embedded in standard Android Compose apps AND PICO OS 6 Spatial SDK apps alike.
    api("net.java.dev.jna:jna:5.17.0@aar")
    api("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("androidx.annotation:annotation:1.8.2")

    testImplementation("junit:junit:4.13.2")
}

afterEvaluate {
    publishing {
        publications {
            create<MavenPublication>("release") {
                from(components["release"])
                groupId = sdkGroup
                artifactId = sdkArtifactId
                version = sdkVersion
            }
        }
    }
}
