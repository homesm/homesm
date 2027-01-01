package io.github.homesm.server;

import android.content.Context;

import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.ArrayList;
import java.util.List;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/** The programs the app carries, the web UI it unpacks, and the command line that starts HomeSM. */
final class Programs {
    /** HomeSM's port: the household's phones open http://<this tablet>:8080/. */
    static final int PORT = 8080;
    /** The modules HomeSM starts itself, each from the program the app carries. */
    private static final String[] MODULES = {"zeesm", "zwsm", "mtsm", "thsm", "tssm"};

    private Programs() {}

    /** A program of the app, installed by Android as lib<name>.so in the native library folder. */
    static File program(Context c, String name) {
        return new File(c.getApplicationInfo().nativeLibraryDir, "lib" + name + ".so");
    }

    static File data(Context c) {
        return new File(c.getFilesDir(), "data");
    }

    static File log(Context c) {
        return new File(c.getFilesDir(), "homesm.log");
    }

    /**
     * The web UI of this version of the app, unpacked from its asset ui.zip once: into ui-<version
     * code>/, beside which the folders of earlier versions are removed.
     */
    static File ui(Context c) throws IOException {
        File files = c.getFilesDir();
        String name = "ui-" + BuildConfig.VERSION_CODE;
        File dir = new File(files, name);
        if (new File(dir, "index.html").isFile()) return dir;
        File part = new File(files, name + ".part");
        delete(part);
        if (!part.mkdirs()) throw new IOException("cannot make " + part);
        String root = part.getCanonicalPath() + File.separator;
        try (InputStream in = c.getAssets().open("ui.zip"); ZipInputStream zip = new ZipInputStream(in)) {
            byte[] buffer = new byte[64 * 1024];
            for (ZipEntry e; (e = zip.getNextEntry()) != null; ) {
                File out = new File(part, e.getName());
                // An entry outside the folder is refused, whatever its name says.
                if (!out.getCanonicalPath().startsWith(root)) throw new IOException("ui.zip names " + e.getName());
                if (e.isDirectory()) {
                    if (!out.isDirectory() && !out.mkdirs()) throw new IOException("cannot make " + out);
                    continue;
                }
                File parent = out.getParentFile();
                if (parent != null && !parent.isDirectory() && !parent.mkdirs()) throw new IOException("cannot make " + parent);
                try (OutputStream o = new FileOutputStream(out)) {
                    for (int n; (n = zip.read(buffer)) > 0; ) o.write(buffer, 0, n);
                }
            }
        }
        if (!new File(part, "index.html").isFile()) throw new IOException("ui.zip holds no index.html");
        delete(dir);
        if (!part.renameTo(dir)) throw new IOException("cannot rename " + part);
        File[] old = files.listFiles((d, n) -> n.startsWith("ui-") && !n.equals(name));
        if (old != null) for (File f : old) delete(f);
        return dir;
    }

    /** The command line of HomeSM's core, with the modules the app carries. */
    static List<String> command(Context c, File ui) {
        List<String> args = new ArrayList<>();
        args.add(program(c, "homesm").getPath());
        args.add("core");
        args.add("--data");
        args.add(data(c).getPath());
        args.add("--ui");
        args.add(ui.getPath());
        args.add("--listen");
        args.add("0.0.0.0:" + PORT);
        for (String m : MODULES) {
            File p = program(c, m);
            if (p.isFile()) {
                args.add("--" + m);
                args.add(p.getPath());
            }
        }
        return args;
    }

    static void delete(File f) {
        File[] children = f.listFiles();
        if (children != null) for (File child : children) delete(child);
        //noinspection ResultOfMethodCallIgnored
        f.delete();
    }
}
