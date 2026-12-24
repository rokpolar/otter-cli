import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val keystoreProperties =
    Properties().apply {
        val file = rootProject.file("keystore.properties")
        if (file.isFile) file.inputStream().use(::load)
    }

fun signingValue(property: String, env: String): String? =
    (keystoreProperties.getProperty(property) ?: System.getenv(env))
        ?.trim()
        ?.takeIf { it.isNotEmpty() }

val releaseStoreFile = signingValue("storeFile", "OTTER_KEYSTORE_FILE")
val releaseStorePassword = signingValue("storePassword", "OTTER_KEYSTORE_PASSWORD")
val releaseKeyAlias = signingValue("keyAlias", "OTTER_KEY_ALIAS")
val releaseKeyPassword = signingValue("keyPassword", "OTTER_KEY_PASSWORD")
val releaseSigningValues =
    listOf(releaseStoreFile, releaseStorePassword, releaseKeyAlias, releaseKeyPassword)

if (releaseSigningValues.any { it != null } && releaseSigningValues.any { it == null }) {
    throw GradleException(
        "릴리스 서명 설정이 일부만 지정되었습니다. storeFile, storePassword, keyAlias, keyPassword를 모두 설정하세요."
    )
}

android {
    namespace = "com.rokpolar.otter.cli"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        applicationId = "com.rokpolar.otter.cli"
        versionCode = 1
        versionName = "0.1.0"
        // 바꾸면 build-native.sh의 min_sdk도 바꾼다.
        minSdk = 29
        targetSdk = 36
    }

    signingConfigs {
        if (releaseStoreFile != null) {
            create("release") {
                storeFile = rootProject.file(releaseStoreFile)
                storePassword = releaseStorePassword
                keyAlias = releaseKeyAlias
                keyPassword = releaseKeyPassword
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
            signingConfig = signingConfigs.findByName("release")
        }
    }

    buildFeatures {
        viewBinding = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    packaging {
        // Rust가 이미 심볼을 제거했다.
        jniLibs.keepDebugSymbols += "**/*.so"
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
        unitTests.all {
            // Rust 인코더와 같은 기준값을 읽는다.
            val golden = rootProject.file("../crates/otter-client-jni/tests/golden/snapshot.bin")
            it.inputs.file(golden)
            it.systemProperty("otter.goldenSnapshot", golden.path)
            // -PhostJniDir=<디렉터리>를 주면 개발 컴퓨터용으로 빌드한 Rust 라이브러리를 실제로 불러
            // NativeBridgeTest를 실행한다. 없으면 건너뛴다.
            providers.gradleProperty("hostJniDir").orNull?.let { dir ->
                it.systemProperty("java.library.path", rootProject.file(dir).path)
                it.systemProperty("otter.hostJni", "true")
                it.outputs.upToDateWhen { false }
            }
        }
    }
}

// .so 없이 만든 APK는 설치는 되지만 열자마자 죽으므로 빌드에서 막는다.
val nativeLibraries =
    listOf("arm64-v8a", "armeabi-v7a", "x86_64").map {
        file("src/main/jniLibs/$it/libotter_client_jni.so")
    }

tasks.matching { it.name.matches(Regex("merge.*JniLibFolders")) }.configureEach {
    doFirst {
        val missing = nativeLibraries.filterNot { it.isFile }
        if (missing.isNotEmpty()) {
            throw GradleException("네이티브 라이브러리가 없습니다. android/build-native.sh를 먼저 실행하세요: $missing")
        }
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.18.0")
    implementation("androidx.appcompat:appcompat:1.8.0")
    implementation("com.google.android.material:material:1.14.0")
    testImplementation("junit:junit:4.13.2")
}
