package app.valence.update

/** A release asset as GitHub lists it. */
data class Asset(val name: String, val url: String, val size: Long, val sha256: String?)

/** This phone's APK in the Nightly. */
data class Release(val version: String, val asset: String, val url: String, val size: Long, val sha256: String?)

/** Version strings and asset names, kept free of Android classes so unit tests can run them. */
object Versions {
    /** `X.Y.Z` with an optional `-nightly.YYYYMMDD`; a release sorts after its nightlies. */
    fun parse(v: String): List<Long>? {
        val core = v.substringBefore('-')
        val pre = if ('-' in v) v.substringAfter('-') else null
        val nums = core.split('.').map { it.toLongOrNull() ?: return null }
        if (nums.size != 3) return null
        val tail = when (pre) {
            null -> Long.MAX_VALUE
            else -> pre.removePrefix("nightly.").takeIf { pre.startsWith("nightly.") }?.toLongOrNull() ?: return null
        }
        return nums + tail
    }

    fun isNewer(candidate: String, current: String): Boolean {
        val c = parse(candidate) ?: return false
        val cur = parse(current) ?: return true // a custom build: offer what's published
        for (i in c.indices) if (c[i] != cur[i]) return c[i] > cur[i]
        return false
    }

    /** `Valence-<version>-arm.apk` for ARM phones, `-x86.apk` for x86 (emulators, some tablets). */
    fun pick(assets: List<Asset>, abi: String): Release? {
        val suffix = if (abi.startsWith("x86")) "-x86.apk" else "-arm.apk"
        return assets.firstNotNullOfOrNull { a ->
            val version = a.name.removePrefix("Valence-").removeSuffix(suffix)
            if (!a.name.startsWith("Valence-") || !a.name.endsWith(suffix) || parse(version) == null) null
            else Release(version, a.name, a.url, a.size, a.sha256)
        }
    }
}
