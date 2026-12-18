import java.util.Properties

plugins { id("com.android.application") }

// Release signing data: android/keystore.properties (git-ignored) or DIMULI_* environment variables.
// Present only when all four values are non-empty. Values are never logged.
fun completeOrNull(data: Map<String, String>): Map<String, String>? =
    data.takeIf { map -> map.size == 4 && map.values.all { it.isNotBlank() } }

val fileSigning: Provider<Map<String, String>> =
    providers.fileContents(rootProject.layout.projectDirectory.file("keystore.properties")).asText.map { text ->
        val props = Properties().apply { load(text.reader()) }
        mapOf(
            "storeFile" to props.getProperty("storeFile", "").trim(),
            "storePassword" to props.getProperty("storePassword", ""),
            "keyAlias" to props.getProperty("keyAlias", "").trim(),
            "keyPassword" to props.getProperty("keyPassword", ""),
        )
    }
val envSigning: Provider<Map<String, String>> =
    providers.environmentVariable("DIMULI_STORE_FILE").map { storeFile ->
        mapOf(
            "storeFile" to storeFile,
            "storePassword" to providers.environmentVariable("DIMULI_STORE_PASSWORD").getOrElse(""),
            "keyAlias" to providers.environmentVariable("DIMULI_KEY_ALIAS").getOrElse(""),
            "keyPassword" to providers.environmentVariable("DIMULI_KEY_PASSWORD").getOrElse(""),
        )
    }
// Read at configuration time (tracked by the configuration cache). Each source is checked on its own, so an
// incomplete keystore.properties cannot shadow complete DIMULI_* variables; null unless one source is complete.
val signingData: Map<String, String>? =
    fileSigning.orNull?.let(::completeOrNull) ?: envSigning.orNull?.let(::completeOrNull)

android {
    namespace = "ch.staeheli.dimuli"
    compileSdk = 37
    buildToolsVersion = "37.0.0"
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "ch.staeheli.dimuli"
        minSdk = 33
        targetSdk = 37
        versionCode = 2
        versionName = "0.1.1"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    signingConfigs {
        if (signingData != null) {
            create("release") {
                val data = signingData
                storeFile = file(data.getValue("storeFile")) // relative paths resolve against android/
                storePassword = data.getValue("storePassword")
                keyAlias = data.getValue("keyAlias")
                keyPassword = data.getValue("keyPassword")
            }
        }
    }

    buildTypes {
        release {
            if (signingData != null) signingConfig = signingConfigs.getByName("release")
            // R8 code and resource shrinking with the default Android rules (AGP 9.3+ DSL); the JNI
            // bridge is protected by src/main/keepRules/jni-bridge.keep.
            optimization { enable = true }
            isDebuggable = false
        }
    }
}

// cargo ndk -> src/main/jniLibs before every build; -PrustAbis=x86_64 for emulator-only builds.
val rustAbis = (findProperty("rustAbis") as String? ?: "arm64-v8a,x86_64").split(",")
val sdkDir = androidComponents.sdkComponents.sdkDirectory
val jniLibsDir = layout.projectDirectory.dir("src/main/jniLibs").asFile

val buildRust = tasks.register<Exec>("buildRust") {
    group = "build"
    description = "Builds libdimuli.so with cargo ndk"
    workingDir = rootDir.parentFile // repository root
    // Incremental: cargo only starts when Rust sources, ABIs or the NDK change.
    inputs.files(
        fileTree(rootDir.parentFile) {
            include("Cargo.toml", "Cargo.lock", "clippy.toml", "crates/**")
            exclude("**/target/**")
        }
    ).withPropertyName("rustSources").withPathSensitivity(PathSensitivity.RELATIVE)
    inputs.property("rustAbis", rustAbis)
    inputs.property("ndkHome", providers.environmentVariable("ANDROID_NDK_HOME").orElse(""))
    outputs.dir(jniLibsDir).withPropertyName("jniLibs")
    doFirst {
        // An APK must never carry a stale .so of an ABI that was not rebuilt.
        jniLibsDir.deleteRecursively()
        // android-activity's Java glue needs the platform jar (cargo-ndk does not set it).
        environment("ANDROID_JAR", sdkDir.get().file("platforms/android-37.0/android.jar").asFile.path)
    }
    commandLine(
        listOf("cargo", "ndk") + rustAbis.flatMap { listOf("-t", it) } +
            listOf("--platform", "33", "-o", jniLibsDir.path, "build", "-p", "dimuli-app", "--lib", "--release")
    )
}

tasks.named("preBuild") { dependsOn(buildRust) }

// Fail fast (before the long cargo build) when a release build has no complete signing data.
// The message names keys and variables only, never values.
val requireReleaseSigning = tasks.register("requireReleaseSigning") {
    val present = signingData != null // captured at configuration time (configuration cache safe)
    doLast {
        if (!present) {
            throw GradleException(
                "Release signing is not configured: create android/keystore.properties (storeFile, " +
                    "storePassword, keyAlias, keyPassword) or set DIMULI_STORE_FILE, DIMULI_STORE_PASSWORD, " +
                    "DIMULI_KEY_ALIAS and DIMULI_KEY_PASSWORD. See docs/STORE_PLAN.md."
            )
        }
    }
}
buildRust { mustRunAfter(requireReleaseSigning) }
tasks.matching { it.name == "preReleaseBuild" }.configureEach { dependsOn(requireReleaseSigning) }
