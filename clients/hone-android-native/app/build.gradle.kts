import java.util.zip.ZipFile

// Emulator-only build: ./gradlew -Pemulator assembleDebug. Adds the x86_64 h3, hone_miner and
// hone_voiceprint libraries from src/emulator/jniLibs (gitignored, built by tools/build-emu-libs.sh).
// The release script never passes -Pemulator and refuses any APK holding lib/x86_64/.
val emulatorBuild = project.hasProperty("emulator")

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

android {
    namespace = "network.hone.app"
    compileSdk = 36

    defaultConfig {
        applicationId = "network.hone.app"   // HONE brand — matches the Rust JNI/uniffi package
        minSdk = 26                            // 8.0+ (foreground services, notification channels)
        targetSdk = 36
        versionCode = 51
        versionName = "1.18.15-beta"
        // Commit shown in the signed device status.
        buildConfigField("String", "GIT_COMMIT", "\"" + (runCatching {
            ProcessBuilder("git", "rev-parse", "--short=8", "HEAD").directory(rootDir).start()
                .inputStream.bufferedReader().readText().trim()
        }.getOrNull()?.ifEmpty { null } ?: "unknown") + "\"")
        buildConfigField("String", "GOOGLE_WEB_CLIENT_ID", "\"" + (System.getenv("HONE_GOOGLE_WEB_CLIENT_ID") ?: "").replace("\\", "\\\\").replace("\"", "\\\"") + "\"")
        // The Rust core is loaded per-ABI as libhone_miner.so (Phase 0b/uniffi).
        // Phones: ARM only. x86_64 exists only in emulator builds (-Pemulator), never shipped.
        ndk { abiFilters += if (emulatorBuild) listOf("x86_64") else listOf("arm64-v8a", "armeabi-v7a") }
        if (emulatorBuild) versionNameSuffix = "-emulator"
    }

    // Two distributions from one code base (store plan section 7):
    //  direct: APK from honemesh.net, with the on-phone node, the self-updater and invite rewards (src/direct);
    //  store:  Google Play (later the App Store), without them (src/store), its own app id; checkStoreApk enforces it.
    flavorDimensions += "dist"
    productFlavors {
        create("direct") { dimension = "dist"; isDefault = true }
        create("store") { dimension = "dist"; applicationIdSuffix = ".store"; versionNameSuffix = "-store" }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro"
            )
            // Release signing config is injected from the vault at build time —
            // NEVER commit a keystore. See docs/SECURE_CLOUD_BACKUP.md.
        }
        debug {
            applicationIdSuffix = ".debug"
            isDebuggable = true
        }
        // What phones get (adb, updater, listeners): ./gradlew assemblePhone. Same package as
        // the installed app (network.hone.app.debug) and the same signing key as the debug
        // builds before it, so phones upgrade in place and keep their seat keys, but NOT
        // debuggable (Android 16 shows a 16 KB compatibility warning for debuggable apps).
        create("phone") {
            initWith(getByName("debug"))
            applicationIdSuffix = ".debug"
            isDebuggable = false
            isJniDebuggable = false
            signingConfig = signingConfigs.getByName("debug")
            matchingFallbacks += listOf("debug")
        }
    }

    // Native libraries stay uncompressed and 16 KB page aligned in the APK.
    packaging { jniLibs { useLegacyPackaging = false } }
    // lintVital crashes inside lint on this project (lint bug); debug builds never ran it either.
    lint { checkReleaseBuilds = false }

    buildFeatures { compose = true; buildConfig = true }
    androidResources { noCompress += "tflite" }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
        // litert 2.3.2's Kotlin API jar carries Kotlin 2.4 metadata; we only call its Java
        // Interpreter API, so skip the metadata check rather than bump the project's Kotlin.
        freeCompilerArgs += "-Xskip-metadata-version-check"
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2024.10.00")
    implementation(composeBom)

    implementation("androidx.credentials:credentials:1.3.0")
    implementation("androidx.credentials:credentials-play-services-auth:1.3.0")
    implementation("com.google.android.libraries.identity.googleid:googleid:1.1.1")

    // Compose + Material 3
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended") // Material Symbols (Decision #3)
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation("androidx.fragment:fragment-ktx:1.8.5") // FragmentActivity for BiometricPrompt
    implementation("androidx.navigation:navigation-compose:2.8.3")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.8.7")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.8.7")

    // Foreground service / background node (Phase 1)
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.work:work-runtime-ktx:2.9.1")

    // Biometric wallet unlock (Phase 2)
    implementation("androidx.biometric:biometric:1.1.0")
    // In-app reference calls (xeno-canto), streamed with a small phone cache.
    implementation("androidx.media3:media3-exoplayer:1.5.1")
    implementation("androidx.media3:media3-datasource:1.5.1")
    implementation("androidx.media3:media3-database:1.5.1")

    // QR generation for receive flow (Phase 2) — no copy-paste; show/scan a code.
    implementation("com.google.zxing:core:3.5.3")
    // uniffi runtime dep for the generated bindings (JNA), added in Phase 0b:
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    // Ed25519 verify of HONE BLE announces (lightweight API only, no JCA provider).
    implementation("org.bouncycastle:bcprov-jdk18on:1.78.1")
    // H3 cells for the coverage map (ships an android-arm64 JNI build).
    implementation("com.uber:h3:4.5.1")
    // Play services fused location (high accuracy) when GMS is present; LocationManager otherwise.
    implementation("com.google.android.gms:play-services-location:21.3.0")

    // Perch v2 on-device (LiteRT, the TensorFlow Lite runtime).
    implementation("com.google.ai.edge.litert:litert:2.3.2")
    // In-app bird photos with capture evidence (focus distance, parallax, motion).
    implementation("androidx.camera:camera-camera2:1.4.2")
    implementation("androidx.camera:camera-lifecycle:1.4.2")
    implementation("androidx.camera:camera-view:1.4.2")
    // Bird maps: MapLibre (BSD-2) with OpenFreeMap tiles (no key).
    implementation("org.maplibre.gl:android-sdk:11.13.5")

    debugImplementation("androidx.compose.ui:ui-tooling")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")   // real org.json for JVM unit tests (firmware manifest)
}

// h3-java ships its Android JNI builds as jar resources, which AGP does not package as
// native libs. Copy them into a generated jniLibs dir; Cells loads them with
// H3Core.newSystemInstance(). The other platforms' binaries are dropped from the APK.
val h3Jni: Configuration by configurations.creating { isTransitive = false }
dependencies { h3Jni("com.uber:h3:4.5.1") }
val extractH3Jni by tasks.registering(Copy::class) {
    from({ zipTree(h3Jni.singleFile) }) {
        include("android-arm64/libh3-java.so", "android-arm/libh3-java.so")
        eachFile { path = path.replace("android-arm64/", "arm64-v8a/").replace("android-arm/", "armeabi-v7a/") }
        includeEmptyDirs = false
    }
    into(layout.buildDirectory.dir("h3jni"))
}
android {
    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("h3jni"))
    if (emulatorBuild) listOf("debug", "phone").forEach { sourceSets[it].jniLibs.srcDir("src/emulator/jniLibs") }
    // golden vectors shared with hone-firmware and the node (tests/vectors at the repo root)
    sourceSets["test"].resources.srcDir("../../../tests/vectors")
    packaging {
        resources.excludes += listOf(
            "android-arm/**", "android-arm64/**", "darwin-arm64/**", "darwin-x64/**",
            "linux-arm64/**", "linux-armv5/**", "linux-armv7/**", "linux-ppc64le/**",
            "linux-s390x/**", "linux-x64/**", "linux-x86/**", "windows-x64/**", "windows-x86/**",
            "META-INF/versions/9/OSGI-INF/MANIFEST.MF",
        )
    }
}
tasks.named("preBuild") { dependsOn(extractH3Jni) }
// Phone builds must never carry x86_64 code (emulator stubs or libraries).
val checkNoX86 by tasks.registering {
    doLast {
        if (emulatorBuild) return@doLast
        val apks = fileTree(layout.buildDirectory.dir("outputs/apk")) { include("**/*.apk") }
        apks.forEach { apk ->
            val bad = zipTree(apk).matching { include("lib/x86_64/**", "lib/x86/**") }.files.map { it.name }
            if (bad.isNotEmpty()) throw GradleException("${apk.name} holds x86 libraries: $bad")
        }
    }
}
tasks.matching { it.name == "assembleDebug" || it.name == "assembleRelease" || it.name == "assemblePhone" }.configureEach { finalizedBy(checkNoX86) }

// Store builds must never carry the on-phone node (libhone_miner) or its screen, the honemesh.net self-updater, the
// install-packages permissions, special-use foreground services, exact alarms or the battery-exemption request
// (Play device and network abuse and FGS policies; Apple 2.4.2 / 3.1.5; store plan section 7). Scans every store
// APK and bundle: native libraries, manifests and dex, and the merged manifest's foreground service types (only
// connectedDevice, location and microphone). -PstoreCheckFlavor=direct checks the direct build instead (it must fail);
// -PstoreCheckDir=<dir under build> checks other packages.
val storeForbiddenManifest = listOf("REQUEST_INSTALL_PACKAGES", "UPDATE_PACKAGES_WITHOUT_USER_ACTION",
    "FOREGROUND_SERVICE_SPECIAL_USE", "PROPERTY_SPECIAL_USE_FGS_SUBTYPE", "SCHEDULE_EXACT_ALARM",
    "REQUEST_IGNORE_BATTERY_OPTIMIZATIONS")
val storeForbiddenDex = listOf("hone_miner", "Lnetwork/hone/app/update/", "Lnetwork/hone/app/storage/", "Lnetwork/hone/app/data/BridgeNodeRepository;",
    "Lnetwork/hone/app/ui/screens/NodeScreenKt;")
fun ByteArray.holds(n: ByteArray): Boolean { outer@ for (i in 0..size - n.size) { for (j in n.indices) if (this[i + j] != n[j]) continue@outer; return true }; return false }
val checkStoreApk by tasks.registering {
    doLast {
        val flavor = (project.findProperty("storeCheckFlavor") as String?) ?: "store"
        val dirs = (project.findProperty("storeCheckDir") as String?)?.let { listOf(it) } ?: listOf("outputs/apk/$flavor", "outputs/bundle")
        val files = dirs.flatMap { d -> fileTree(layout.buildDirectory.dir(d)) { include("**/*.apk", "**/*store*.aab", "**/*Store*.aab") }.files }
        val bad = ArrayList<String>()
        files.forEach { f ->
            ZipFile(f).use { z ->
                for (e in z.entries()) {
                    if (e.name.endsWith("libhone_miner.so")) { bad += "${f.name}: ${e.name}"; continue }
                    if (!(e.name.endsWith("AndroidManifest.xml") || e.name.endsWith(".dex"))) continue
                    val b = z.getInputStream(e).readBytes()
                    for (n in if (e.name.endsWith(".dex")) storeForbiddenDex else storeForbiddenManifest + storeForbiddenDex)
                        if (b.holds(n.toByteArray(Charsets.UTF_8)) || b.holds(n.toByteArray(Charsets.UTF_16LE))) bad += "${f.name}: ${e.name} holds $n"
                }
            }
        }
        val allowedFgs = setOf("connectedDevice", "location", "microphone")
        val manifests = fileTree(layout.buildDirectory.dir("intermediates/merged_manifests")) { include("$flavor*/**/AndroidManifest.xml") }.files
        manifests.forEach { m ->
            Regex("""android:name="([^"]+)"[^>]*?android:foregroundServiceType="([^"]+)"""").findAll(m.readText()).forEach { r ->
                val extra = r.groupValues[2].split("|").filter { it !in allowedFgs }
                if (extra.isNotEmpty()) bad += "${m.parentFile.name}: service ${r.groupValues[1]} has foreground type ${extra.joinToString("|")}"
            }
        }
        if (manifests.isEmpty() && files.isNotEmpty()) bad += "no merged manifest found to check service types"
        if (bad.isNotEmpty()) throw GradleException("store build carries direct-only parts: " + bad.joinToString("; "))
        logger.lifecycle("checkStoreApk: ${files.size} store package(s) clean")
    }
}
tasks.matching { it.name.startsWith("assembleStore") || it.name.startsWith("bundleStore") }.configureEach { finalizedBy(checkStoreApk) }
