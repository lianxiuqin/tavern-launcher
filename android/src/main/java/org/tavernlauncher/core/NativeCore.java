package org.tavernlauncher.core;

/**
 * JNI bridge to the shared Rust core library (libtavern_core.so).
 * All manifest validation, path checks, and PR_SET_PDEATHSIG-protected Node
 * process management execute in the same compiled Rust core.
 */
public final class NativeCore {
    static {
        System.loadLibrary("tavern_core");
    }

    private NativeCore() {}

    public static native String coreVersion();

    public static native String installStatus(String cache);
    public static native boolean installing(String id);
    public static native String installStock(String id, String programRoot, String cache,
            String options, int ownedFd);

    public static native String validateManifestJson(
            String manifestJson,
            String platform,
            String arch);

    public static native String checkRelativePath(String rawPath);

    public static native String checkBaseDir(String rawDir);

    /** Spawns Node with PR_SET_PDEATHSIG(SIGTERM) armed to prevent orphan leaks on Android 10-15. */
    public static native String spawnProtectedNode(String requestJson);

    /** Verifies /proc/<pid>/cwd matches expectedWorkingDir before any stop/kill action. */
    public static native boolean isProcessOwned(int pid, String expectedWorkingDir);

    /** Sends SIGTERM (forceKill=false) or SIGKILL (forceKill=true) after ownership verification. */
    public static native String signalOwnedProcess(
            int pid,
            String expectedWorkingDir,
            boolean forceKill);
}
