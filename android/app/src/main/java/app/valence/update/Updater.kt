package app.valence.update

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInstaller
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.util.Log
import app.valence.ValenceApp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

/**
 * Self-updating from the GitHub "Nightly" release: finds the APK for this phone's CPU family,
 * downloads it (checked against the SHA-256 GitHub lists for it) and hands it to Android's
 * package installer, which asks the user to confirm. Nightlies are all signed with the same key
 * and keep version code 1, so each installs over the last.
 *
 * Debuggable builds don't check (they're signed with a different key, so the install would fail).
 */
class Updater(private val app: ValenceApp, private val scope: CoroutineScope) {
    sealed interface State {
        data object Off : State
        data object Idle : State
        data object Checking : State
        data object UpToDate : State
        data object NoBuild : State
        data class Downloading(val release: Release, val done: Long) : State
        data class Ready(val release: Release, val file: File) : State
        data object Installing : State
        data class Failed(val message: String) : State
    }

    val current: String = runCatching { app.packageManager.getPackageInfo(app.packageName, 0).versionName }.getOrNull() ?: "0.1.0"
    private val enabled = app.applicationInfo.flags and ApplicationInfo.FLAG_DEBUGGABLE == 0

    private val _state = MutableStateFlow<State>(if (enabled) State.Idle else State.Off)
    val state: StateFlow<State> = _state

    private var job: Job? = null
    private var installing: State.Ready? = null
    private val dir get() = File(app.cacheDir, "updates")

    /** On launch: checks at most every few hours, when automatic updates are on. */
    fun checkIfDue() {
        if (!enabled || !app.prefs.autoUpdate.value) return
        if (System.currentTimeMillis() - app.prefs.lastUpdateCheck.value < CHECK_EVERY_MS) return
        check(manual = false)
    }

    /** Looks for a newer build and downloads it; `manual` also reports "up to date" and failures. */
    fun check(manual: Boolean, onResult: (String) -> Unit = {}) {
        if (!enabled || job?.isActive == true) return
        if (!manual && _state.value is State.Ready) return
        job = scope.launch {
            _state.value = State.Checking
            val release = try {
                withContext(Dispatchers.IO) { fetchRelease() }
            } catch (e: Exception) {
                Log.w(TAG, "update check failed", e)
                val msg = "Couldn't check for updates: ${e.message ?: e.javaClass.simpleName}"
                _state.value = State.Failed(msg)
                if (manual) onResult(msg)
                return@launch
            }
            app.prefs.lastUpdateCheck.value = System.currentTimeMillis()
            if (release == null) {
                _state.value = State.NoBuild
                if (manual) onResult("There's no build for this phone in the Nightly yet")
                return@launch
            }
            if (!Versions.isNewer(release.version, current)) {
                _state.value = State.UpToDate
                if (manual) onResult("Valence is up to date")
                return@launch
            }
            Log.i(TAG, "update available: ${release.version}")
            download(release, onResult)
        }
    }

    private suspend fun download(release: Release, onResult: (String) -> Unit) {
        _state.value = State.Downloading(release, 0)
        try {
            val file = withContext(Dispatchers.IO) { fetchTo(release) { _state.value = State.Downloading(release, it) } }
            _state.value = State.Ready(release, file)
            onResult("Valence ${release.version} is ready to install")
            readyListener?.invoke(release)
        } catch (e: Exception) {
            Log.w(TAG, "update download failed", e)
            val msg = "Couldn't download the update: ${e.message ?: e.javaClass.simpleName}"
            _state.value = State.Failed(msg)
            onResult(msg)
        }
    }

    /** Told when a download finishes on its own (the UI offers Install). */
    var readyListener: ((Release) -> Unit)? = null

    private fun fetchRelease(): Release? {
        val c = URL(RELEASE_API).openConnection() as HttpURLConnection
        try {
            c.connectTimeout = 20_000
            c.readTimeout = 30_000
            c.setRequestProperty("Accept", "application/vnd.github+json")
            c.setRequestProperty("User-Agent", "Valence-Android/$current")
            if (c.responseCode == 404) return null // briefly, while the Nightly is being replaced
            if (c.responseCode !in 200..299) throw IllegalStateException("GitHub answered ${c.responseCode}")
            val json = JSONObject(c.inputStream.bufferedReader().use { it.readText() })
            val assets = json.optJSONArray("assets") ?: return null
            val list = (0 until assets.length()).map { i ->
                val a = assets.getJSONObject(i)
                Asset(
                    a.optString("name"),
                    a.optString("browser_download_url"),
                    a.optLong("size"),
                    a.optString("digest").removePrefix("sha256:").lowercase().ifEmpty { null },
                )
            }
            return Versions.pick(list, Build.SUPPORTED_ABIS.firstOrNull().orEmpty())
        } finally {
            c.disconnect()
        }
    }

    private fun fetchTo(release: Release, progress: (Long) -> Unit): File {
        dir.mkdirs()
        dir.listFiles()?.filter { it.name != release.asset }?.forEach { it.delete() }
        val file = File(dir, release.asset)
        if (file.isFile && verify(file, release) == null) return file
        val part = File(dir, release.asset + ".part")
        val c = URL(release.url).openConnection() as HttpURLConnection
        try {
            c.connectTimeout = 20_000
            c.readTimeout = 60_000
            c.setRequestProperty("User-Agent", "Valence-Android/$current")
            if (c.responseCode !in 200..299) throw IllegalStateException("GitHub answered ${c.responseCode}")
            var done = 0L
            var lastReport = 0L
            c.inputStream.use { input ->
                part.outputStream().use { out ->
                    val buf = ByteArray(1 shl 16)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        out.write(buf, 0, n)
                        done += n
                        if (done - lastReport > 256 * 1024) {
                            progress(done)
                            lastReport = done
                        }
                    }
                }
            }
        } finally {
            c.disconnect()
        }
        verify(part, release)?.let {
            part.delete()
            throw IllegalStateException(it)
        }
        if (!part.renameTo(file)) throw IllegalStateException("couldn't save the download")
        return file
    }

    private fun verify(f: File, r: Release): String? {
        if (r.size > 0 && f.length() != r.size) return "the download is ${f.length()} bytes, expected ${r.size}"
        val want = r.sha256 ?: return null
        val md = MessageDigest.getInstance("SHA-256")
        f.inputStream().use { input ->
            val buf = ByteArray(1 shl 16)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                md.update(buf, 0, n)
            }
        }
        val got = md.digest().joinToString("") { "%02x".format(it) }
        return if (got == want) null else "the download didn't match its checksum"
    }

    /** True when Android lets Valence install apps; otherwise [allowInstalls] opens the switch. */
    fun canInstall(): Boolean = app.packageManager.canRequestPackageInstalls()

    fun allowInstalls(context: Context) {
        context.startActivity(
            Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${app.packageName}"))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /** Hands the downloaded APK to the package installer; Android asks the user to confirm. */
    fun install() {
        val ready = _state.value as? State.Ready ?: return
        installing = ready
        _state.value = State.Installing
        scope.launch(Dispatchers.IO) {
            try {
                val installer = app.packageManager.packageInstaller
                val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
                    setAppPackageName(app.packageName)
                    if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
                }
                val id = installer.createSession(params)
                installer.openSession(id).use { session ->
                    session.openWrite("valence.apk", 0, ready.file.length()).use { out ->
                        ready.file.inputStream().use { it.copyTo(out) }
                        session.fsync(out)
                    }
                    val intent = Intent(app, InstallReceiver::class.java).setPackage(app.packageName)
                    val pi = PendingIntent.getBroadcast(app, id, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE)
                    session.commit(pi.intentSender)
                }
            } catch (e: Exception) {
                Log.w(TAG, "install failed", e)
                failed("Couldn't install the update: ${e.message ?: e.javaClass.simpleName}")
            }
        }
    }

    /**
     * The user cancelled (`message` null: Install is offered again) or the installer failed (the
     * download stays; the next check finds it already verified).
     */
    internal fun failed(message: String?) {
        val ready = installing ?: return
        _state.value = if (message == null) ready else State.Failed(message)
    }

    companion object {
        private const val TAG = "Updater"
        const val RELEASE_API = "https://api.github.com/repos/ItsAlphaNeon/Valence/releases/tags/nightly"
        const val CHECK_EVERY_MS = 6 * 3600 * 1000L
    }
}

/** Gets the package installer's answer for an update session. */
class InstallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val updater = (context.applicationContext as ValenceApp).updater
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirm = (if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java) else intent.getParcelableExtra(Intent.EXTRA_INTENT))
                confirm?.let { context.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }
            }
            PackageInstaller.STATUS_SUCCESS -> Unit // this process is replaced
            PackageInstaller.STATUS_FAILURE_ABORTED -> updater.failed(null)
            else -> updater.failed(intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "the installer failed ($status)")
        }
    }
}
