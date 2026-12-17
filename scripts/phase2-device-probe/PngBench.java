import android.graphics.Bitmap;
import android.graphics.BitmapFactory;

/** Device-side PNG decode benchmark (native libpng via BitmapFactory). */
public class PngBench {
    public static void main(String[] args) {
        int iters = Integer.parseInt(args[0]);
        // Warm up.
        for (int a = 1; a < args.length; a++) {
            Bitmap b = BitmapFactory.decodeFile(args[a]);
            if (b == null) {
                System.out.println("warmup decode failed: " + args[a]);
                continue;
            }
            b.recycle();
        }
        long totalNs = 0;
        for (int a = 1; a < args.length; a++) {
            long t0 = System.nanoTime();
            for (int i = 0; i < iters; i++) {
                Bitmap b = BitmapFactory.decodeFile(args[a]);
                if (b == null) {
                    throw new RuntimeException("decode failed " + args[a]);
                }
                b.recycle();
            }
            long dt = System.nanoTime() - t0;
            totalNs += dt;
            System.out.println(String.format("%s: %.2f ms/decode", args[a], dt / 1e6 / iters));
        }
        System.out.println(String.format("TOTAL per iteration: %.2f ms (%d files)", totalNs / 1e6 / iters, args.length - 1));
    }
}
