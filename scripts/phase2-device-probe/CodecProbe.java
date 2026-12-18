import android.media.MediaCodec;
import android.media.MediaCodecList;
import android.media.MediaExtractor;
import android.media.MediaFormat;

import java.io.FileOutputStream;
import java.nio.ByteBuffer;

/**
 * Phase 2 real-device MediaCodec probe.
 * Runs under app_process (shell uid) on the phone. For each file:
 * MediaExtractor -> MediaCodec configure -> decode all samples -> report.
 * With "-d <prefix> <file...>", also writes the first few decoded output
 * buffers to "<prefix>_<frame>.bin" for pixel comparison on the host.
 */
public class CodecProbe {
    static String stage = "start";

    public static void main(String[] args) throws Exception {
        MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
        String dumpPrefix = null;
        int argStart = 0;
        if (args.length >= 2 && args[0].equals("-d")) {
            dumpPrefix = args[1];
            argStart = 2;
        }
        for (int ai = argStart; ai < args.length; ai++) {
            String path = args[ai];
            stage = "open";
            System.out.println("== " + path + " ==");
            MediaExtractor ex = new MediaExtractor();
            MediaCodec codec = null;
            try {
                ex.setDataSource(path);
                int track = -1;
                for (int i = 0; i < ex.getTrackCount(); i++) {
                    MediaFormat f = ex.getTrackFormat(i);
                    String mime = f.getString(MediaFormat.KEY_MIME);
                    if (mime != null && mime.startsWith("video/")) {
                        track = i;
                        break;
                    }
                }
                if (track < 0) {
                    System.out.println("RESULT FAIL no video track");
                    continue;
                }
                ex.selectTrack(track);
                MediaFormat fmt = ex.getTrackFormat(track);
                String mime = fmt.getString(MediaFormat.KEY_MIME);
                int w = fmt.containsKey(MediaFormat.KEY_WIDTH) ? fmt.getInteger(MediaFormat.KEY_WIDTH) : -1;
                int h = fmt.containsKey(MediaFormat.KEY_HEIGHT) ? fmt.getInteger(MediaFormat.KEY_HEIGHT) : -1;
                Integer profile = fmt.containsKey(MediaFormat.KEY_PROFILE) ? fmt.getInteger(MediaFormat.KEY_PROFILE) : null;
                Integer csd0 = fmt.containsKey("csd-0") ? fmt.getByteBuffer("csd-0").remaining() : null;
                System.out.println("format mime=" + mime + " " + w + "x" + h
                        + " profile=" + profile + " csd0=" + csd0);
                String decName = null;
                try {
                    decName = list.findDecoderForFormat(fmt);
                } catch (Throwable t) {
                    System.out.println("findDecoderForFormat threw " + t);
                }
                System.out.println("findDecoderForFormat=" + decName);
                codec = decName != null
                        ? MediaCodec.createByCodecName(decName)
                        : MediaCodec.createDecoderByType(mime);
                System.out.println("using " + codec.getCodecInfo().getName());
                stage = "configure";
                codec.configure(fmt, null, null, 0);
                stage = "start";
                codec.start();
                stage = "decode";

                MediaCodec.BufferInfo bi = new MediaCodec.BufferInfo();
                boolean inputDone = false;
                int frames = 0;
                int dumped = 0;
                long t0 = -1, t1 = -1;
                long deadline = System.currentTimeMillis() + 20000;
                while (System.currentTimeMillis() < deadline) {
                    if (!inputDone) {
                        int inIdx = codec.dequeueInputBuffer(5000);
                        if (inIdx >= 0) {
                            ByteBuffer inBuf = codec.getInputBuffer(inIdx);
                            int n = ex.readSampleData(inBuf, 0);
                            if (n < 0) {
                                codec.queueInputBuffer(inIdx, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM);
                                inputDone = true;
                            } else {
                                if (t0 < 0) t0 = System.nanoTime();
                                long pts = ex.getSampleTime();
                                codec.queueInputBuffer(inIdx, 0, n, pts, 0);
                                ex.advance();
                            }
                        }
                    }
                    int outIdx = codec.dequeueOutputBuffer(bi, 5000);
                    if (outIdx >= 0) {
                        frames++;
                        if (dumpPrefix != null && dumped < 4 && bi.size > 0) {
                            ByteBuffer ob = codec.getOutputBuffer(outIdx);
                            if (ob != null) {
                                ob.position(bi.offset);
                                ob.limit(bi.offset + bi.size);
                                byte[] data = new byte[bi.size];
                                ob.get(data);
                                String outPath = dumpPrefix + "_" + dumped + ".bin";
                                try (FileOutputStream fos = new FileOutputStream(outPath)) {
                                    fos.write(data);
                                }
                                System.out.println("dump " + dumped + " -> " + outPath
                                        + " size=" + bi.size + " capacity=" + ob.capacity());
                                dumped++;
                            }
                        }
                        if ((bi.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                            codec.releaseOutputBuffer(outIdx, false);
                            t1 = System.nanoTime();
                            break;
                        }
                        codec.releaseOutputBuffer(outIdx, false);
                    } else if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        System.out.println("output format: " + codec.getOutputFormat());
                    }
                }
                double msPerFrame = (frames > 0 && t0 > 0 && t1 > t0)
                        ? (t1 - t0) / 1e6 / frames : -1;
                codec.stop();
                codec.release();
                codec = null;
                System.out.println("RESULT " + (frames > 0 ? "OK" : "FAIL") + " frames=" + frames
                        + " msPerFrame=" + (msPerFrame < 0 ? "n/a" : String.format("%.2f", msPerFrame)));
            } catch (Throwable t) {
                System.out.println("RESULT FAIL stage=" + stage + " "
                        + t.getClass().getSimpleName() + ": " + t.getMessage());
            } finally {
                if (codec != null) {
                    try { codec.release(); } catch (Throwable ignored) {}
                }
                try { ex.release(); } catch (Throwable ignored) {}
            }
        }
    }
}
