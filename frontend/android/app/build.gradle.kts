import java.util.Properties

plugins {
    id("com.android.application")
    // The Flutter Gradle Plugin must be applied after the Android and Kotlin Gradle plugins.
    id("dev.flutter.flutter-gradle-plugin")
}

android {
    namespace = "dev.harumi.haruincus"
    compileSdk = flutter.compileSdkVersion
    ndkVersion = flutter.ndkVersion

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    defaultConfig {
        applicationId = "dev.harumi.haruincus"
        // You can update the following values to match your application needs.
        // For more information, see: https://flutter.dev/to/review-gradle-config.
        // flutter_secure_storage needs API 24.
        minSdk = maxOf(flutter.minSdkVersion, 24)
        targetSdk = flutter.targetSdkVersion
        // Uses the version code from pubspec.yaml. When using split APKs, 1000 * ABI_VERSION
        // is added automatically by Flutter. (https://developer.android.com/studio/build/configure-apk-splits#configure-APK-versions)
        // You can force using the value of versionCode by specifying the `-P force-version-code-ignoring-abi=true`
        // flag during build.
        versionCode = flutter.versionCode
        versionName = flutter.versionName
    }

    // The release key stays outside the repo: INCUS_UI_KEY_PROPERTIES names a file that describes it
    // (tools/apk/keygen.sh writes one). Without the variable the debug key signs, so `flutter run --release` works.
    val keyPropertiesPath: String? = System.getenv("INCUS_UI_KEY_PROPERTIES")
    if (keyPropertiesPath != null) {
        val keyPropertiesFile = file(keyPropertiesPath)
        if (!keyPropertiesFile.isFile) {
            throw GradleException("INCUS_UI_KEY_PROPERTIES: no such file: $keyPropertiesPath")
        }
        val keyProperties = Properties().apply { keyPropertiesFile.inputStream().use { load(it) } }
        fun required(name: String): String =
            keyProperties.getProperty(name)?.takeIf { it.isNotBlank() }
                ?: throw GradleException("$keyPropertiesPath has no $name")
        signingConfigs.create("release") {
            storeFile = file(required("storeFile"))
            storePassword = required("storePassword")
            keyAlias = required("keyAlias")
            keyPassword = required("keyPassword")
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName(if (keyPropertiesPath == null) "debug" else "release")
        }
    }
}

kotlin {
    compilerOptions {
        jvmTarget = org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17
    }
}

flutter {
    source = "../.."
}
