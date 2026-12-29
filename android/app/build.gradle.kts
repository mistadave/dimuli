import java.io.ByteArrayOutputStream
import java.util.Properties
import javax.inject.Inject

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
        versionCode = 10
        versionName = "0.5.1"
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

// The commit that build.rs embeds into the library ("" without Git or a repository). Only used to notice that
// buildRust is out of date after a commit or when the dirty state changes without a change to the Rust sources.
abstract class GitState : ValueSource<String, GitState.Params> {
    interface Params : ValueSourceParameters {
        val repository: DirectoryProperty
    }

    @get:Inject
    abstract val execOperations: ExecOperations

    private fun git(vararg args: String): String? = try {
        val output = ByteArrayOutputStream()
        val result = execOperations.exec {
            workingDir = parameters.repository.get().asFile
            commandLine(listOf("git") + args)
            standardOutput = output
            errorOutput = ByteArrayOutputStream()
            isIgnoreExitValue = true
        }
        if (result.exitValue == 0) output.toString().trim() else null
    } catch (_: Exception) {
        null // git is not installed
    }

    override fun obtain(): String {
        val hash = git("rev-parse", "--short=7", "HEAD") ?: return ""
        // Same paths as BUILD_INPUTS in crates/dimuli-app/build.rs.
        val changes = git(
            "--no-optional-locks", "status", "--porcelain", "--untracked-files=no", "--",
            "Cargo.toml", "Cargo.lock", "crates",
            "android/app/src/main/AndroidManifest.xml", "android/app/src/main/kotlin",
            "android/app/src/main/res", "android/app/src/main/keepRules",
            "android/app/build.gradle.kts", "android/build.gradle.kts",
            "android/settings.gradle.kts", "android/gradle.properties",
        ) ?: return ""
        return if (changes.isEmpty()) hash else "$hash-dirty"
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
    inputs.property("placePackUrl", providers.environmentVariable("DIMULI_PLACE_PACK_URL").orElse(""))
    inputs.property("gitCommit", providers.of(GitState::class) {
        parameters.repository.set(rootProject.layout.projectDirectory.dir(".."))
    })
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

// The recognition models ship once as assets (not per ABI): manifest.tsv and exactly the files it names.
abstract class SyncModels : DefaultTask() {
    @get:InputFiles
    @get:PathSensitive(PathSensitivity.NAME_ONLY)
    abstract val models: ConfigurableFileCollection

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @get:Inject
    abstract val fileSystem: FileSystemOperations

    @TaskAction
    fun sync() {
        val missing = models.files.filterNot { it.isFile }.map { it.name }
        if (missing.isNotEmpty()) throw GradleException("Missing model files: $missing")
        fileSystem.sync {
            from(models)
            into(outputDir.dir("models"))
        }
    }
}

val modelsDir = rootProject.layout.projectDirectory.dir("../crates/dimuli-app/models")
val modelManifest = modelsDir.file("manifest.tsv")
val syncModels = tasks.register<SyncModels>("syncModels") {
    description = "Copies the recognition models into the generated assets"
    models.from(modelManifest)
    models.from(providers.fileContents(modelManifest).asText.map { text ->
        text.lines().drop(1).filter { it.isNotBlank() }.map { line ->
            val name = line.split('\t').getOrElse(1) { "" }
            if (!Regex("[A-Za-z0-9][A-Za-z0-9._-]*").matches(name)) {
                throw GradleException("Invalid file name in the model manifest")
            }
            modelsDir.file(name)
        }.distinct()
    })
}

androidComponents {
    onVariants { variant ->
        variant.sources.assets?.addGeneratedSourceDirectory(syncModels, SyncModels::outputDir)
    }
}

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
