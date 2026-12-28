// Read raw DEFLATE on stdin. Each line is a non-final block boundary
// (uncompressed bytes, compressed bits). No APK or filesystem access.
#include <stdio.h>
#include <zlib.h>

int main(void) {
    unsigned char input[65536], output[65536];
    z_stream s = {0};
    if (inflateInit2(&s, -MAX_WBITS) != Z_OK) return 1;
    puts("0 0");
    unsigned int count = 0;
    int rc;
    do {
        if (!s.avail_in) {
            s.next_in = input;
            s.avail_in = fread(input, 1, sizeof(input), stdin);
            if (ferror(stdin)) { inflateEnd(&s); return 2; }
        }
        s.next_out = output;
        s.avail_out = sizeof(output);
        rc = inflate(&s, Z_BLOCK);
        if (s.total_out > 128UL * 1024 * 1024) { inflateEnd(&s); return 3; }
        // zlib sets bit 7 after a block, bit 6 in the final block, and
        // the three low bits to the number of unconsumed input bits.
        if (rc == Z_OK && (s.data_type & 128) && !(s.data_type & 64)) {
            if (++count > 65536) { inflateEnd(&s); return 4; }
            printf("%lu %lu\n", s.total_out, s.total_in * 8 - (s.data_type & 7));
        }
    } while (rc == Z_OK);
    inflateEnd(&s);
    return rc == Z_STREAM_END && !ferror(stdout) ? 0 : 5;
}
