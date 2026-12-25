package io.github.juanluci.starling;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.provider.DocumentsContract;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.Files;
import java.util.Arrays;
import java.util.List;

/**
 * A player's things in Starling, for Starling Voz, which is another app to Android. Starling shows
 * its game folder to the system as a documents provider (GameFolderProvider), so the system's
 * folder picker, opened on it, gives this app read access to it. What the game brings over is
 * copied whole into the app's own files, where the game takes it from
 * (crates/sunrise-client/src/starling_import.rs `picked_dir`). When Starling's folder is in shared
 * storage the game reads it there by itself, without this.
 */
final class StarlingImport {
    static final String PACKAGE = "io.github.juanluci.starling";
    private static final String AUTHORITY = PACKAGE + ".documents";
    /** Why the process is held in the foreground while the copy runs (WorkService). */
    private static final String REASON = "starling-import";
    /** What a world keeps that is the running game's, not the world's. */
    private static final String LOCK = "session.lock";

    /** starling_import.rs SETTINGS, CONTENT, SERVERS and PROFILES, which the test compares. */
    private static final List<String> BROUGHT = Arrays.asList(
            "controls",
            "android-launcher.json",
            "sunrise-mods.txt",
            "sunrise-graphics.txt",
            "sunrise-extras.txt",
            "sunrise-controller.txt",
            "sunrise-player.txt",
            "sunrise.txt",
            "sunrise-touch.json",
            "sunrise-keypad.json",
            "touch-layout.json",
            "options.txt",
            "saves",
            "resourcepacks",
            "datapacks",
            "shaderpacks",
            "sunrise-mods",
            "skins",
            "servers.dat",
            "profiles");

    /** The states android.rs `StarlingImport` reads. */
    private static final int IDLE = 0;
    private static final int COPYING = 1;
    private static final int FAILED = 2;

    private static volatile int state = IDLE;

    private StarlingImport() {}

    /** Whether Starling is on the phone (its package is declared in the manifest's queries). */
    static boolean installed(Context context) {
        try {
            context.getPackageManager().getPackageInfo(PACKAGE, 0);
            return true;
        } catch (PackageManager.NameNotFoundException e) {
            return false;
        }
    }

    static int state() {
        return state;
    }

    /** The system's folder picker, opened on Starling's folder. */
    static Intent picker() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI,
                DocumentsContract.buildDocumentUri(AUTHORITY, GameFolder.ROOT));
        return intent;
    }

    /** The player is sent to the picker: an earlier try's failure is over. */
    static void asked() {
        state = IDLE;
    }

    static void noPicker() {
        state = FAILED;
    }

    /** Copy what `tree` holds for the game, on a thread of its own. */
    static void start(final Activity activity, final Uri tree) {
        state = COPYING;
        new Thread(new Runnable() {
            @Override
            public void run() {
                WorkService.hold(activity, REASON, "Bringing your things over from Starling", true);
                try {
                    bring(activity.getContentResolver(), tree, activity.getFilesDir());
                    state = IDLE;
                } catch (IOException | RuntimeException e) {
                    android.util.Log.w("starling", "could not bring Starling's files over", e);
                    state = FAILED;
                } finally {
                    WorkService.hold(activity, REASON, "", false);
                }
            }
        }, "starling-import").start();
    }

    private static void bring(ContentResolver files, Uri tree, File own) throws IOException {
        if (!AUTHORITY.equals(tree.getAuthority())
                || !GameFolder.ROOT.equals(DocumentsContract.getTreeDocumentId(tree))) {
            throw new IOException("not Starling's folder: " + tree);
        }
        File whole = new File(own, "starling-import-picked");
        File part = new File(own, "starling-import-picked.part");
        delete(whole);
        delete(part);
        try {
            if (!part.mkdirs()) {
                throw new IOException("could not make " + part);
            }
            int brought = 0;
            for (SunriseImport.Item item : SunriseImport.children(files, tree, GameFolder.ROOT)) {
                if (BROUGHT.contains(item.name)) {
                    copy(files, tree, item, part);
                    brought++;
                }
            }
            if (brought == 0 || !part.renameTo(whole)) {
                throw new IOException("nothing came over");
            }
        } catch (IOException | RuntimeException e) {
            delete(part);
            throw e;
        }
    }

    /** One document into `folder`, with all it holds when it is a folder itself. */
    private static void copy(ContentResolver files, Uri tree, SunriseImport.Item item, File folder)
            throws IOException {
        if (LOCK.equals(item.name)) {
            return;
        }
        if (!GameFolder.validName(item.name)) {
            throw new IOException("not a file's name: " + item.name);
        }
        File to = new File(folder, item.name);
        if (item.folder) {
            if (!to.mkdir()) {
                throw new IOException("could not make " + to);
            }
            for (SunriseImport.Item child : SunriseImport.children(files, tree, item.id)) {
                copy(files, tree, child, to);
            }
            return;
        }
        try (InputStream in = SunriseImport.open(files, tree, item.id);
                OutputStream out = new FileOutputStream(to)) {
            SunriseImport.copy(in, out);
        }
    }

    private static void delete(File file) throws IOException {
        if (file.isDirectory() && !Files.isSymbolicLink(file.toPath())) {
            File[] children = file.listFiles();
            for (File child : children == null ? new File[0] : children) {
                delete(child);
            }
        }
        Files.deleteIfExists(file.toPath());
    }
}
