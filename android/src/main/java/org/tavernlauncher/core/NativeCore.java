package org.tavernlauncher.core;

/**
 * JNI bridge to the shared Rust core library (libtavern_core.so).
 * All manifest validation, path checks, and state rules execute in the same
 * compiled core shared with Windows x64.
 */
public final class NativeCore {
    static {
        System.loadLibrary("tavern_core");
    }

    private NativeCore() {}

    public static native String coreVersion();

    public static native String validateManifestJson(
            String manifestJson,
            String platform,
            String arch);

    public static native String checkRelativePath(String rawPath);

    public static native String checkBaseDir(String rawDir);
}
