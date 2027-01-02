// HomeSM Server for Android. Plain Java on Android's own API: no library beside the Android
// Gradle plugin. packaging/android-server.sh passes these properties:
//   homesm.version      the version, as Cargo.toml names it (versionName)
//   homesm.versionCode  the commit's time in minutes, so a later build installs over an earlier one
//   homesm.programs     a folder with jniLibs/<abi>/lib<program>.so and assets/ui.zip
//   homesm.signing      a properties file with storeFile, storePassword, keyAlias, keyPassword;
//                       left out, the release build is not signed
import java.util.Properties

plugins {
    id("com.android.application") version "8.13.2"
}

val homesmVersion = providers.gradleProperty("homesm.version").getOrElse("0.0.0")
val homesmVersionCode = providers.gradleProperty("homesm.versionCode").getOrElse("1").toInt()
val programs = providers.gradleProperty("homesm.programs").getOrElse("build/programs")
val signing = providers.gradleProperty("homesm.signing").orNull?.let { path ->
    val file = file(path)
    Properties().apply { file.inputStream().use { load(it) } } to file.parentFile
}

android {
    namespace = "io.github.homesm.server"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        applicationId = "io.github.homesm.server"
        minSdk = 26
        targetSdk = 36
        versionCode = homesmVersionCode
        versionName = homesmVersion
    }

    signingConfigs {
        if (signing != null) {
            val (p, dir) = signing
            create("homesm") {
                storeFile = dir.resolve(p.getProperty("storeFile"))
                storePassword = p.getProperty("storePassword")
                keyAlias = p.getProperty("keyAlias")
                keyPassword = p.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            if (signing != null) signingConfig = signingConfigs.getByName("homesm")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDir("$programs/jniLibs")
            assets.srcDir("$programs/assets")
        }
    }

    packaging {
        jniLibs {
            // Installed as files, in the app's native library folder: the only place an app may
            // start programs from. They are stripped already.
            useLegacyPackaging = true
            keepDebugSymbols += "**/*.so"
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    lint {
        abortOnError = true
        warningsAsErrors = false
    }
}
