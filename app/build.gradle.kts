plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "com.bitcut.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.bitcut.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a") }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the auto-generated debug key so the APK installs directly (side-loading).
            // Use your own keystore if you ever publish the app.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
    buildFeatures { compose = true }
    lint { checkReleaseBuilds = false }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.10.01")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-viewmodel-ktx:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")
}

// ---------------------------------------------------------------------------------------------
// Rust engine: cross-compiled with cargo-ndk straight into src/main/jniLibs.
// Needs: rustup targets aarch64-linux-android + armv7-linux-androideabi, `cargo install cargo-ndk`,
// and ANDROID_NDK_HOME. Pass -PskipRust if you already built the .so files yourself.
// ---------------------------------------------------------------------------------------------
if (!providers.gradleProperty("skipRust").isPresent) {
    val cargoNdk = tasks.register<Exec>("cargoNdk") {
        group = "build"
        description = "Builds libbitcut_jni.so with cargo-ndk"
        workingDir = rootProject.file("rust")
        commandLine(
            "cargo", "ndk",
            "-t", "arm64-v8a", "-t", "armeabi-v7a",
            "-P", "26",
            "-o", file("src/main/jniLibs").absolutePath,
            "build", "--release", "-p", "bitcut-jni",
        )
    }
    tasks.named("preBuild") { dependsOn(cargoNdk) }
}
