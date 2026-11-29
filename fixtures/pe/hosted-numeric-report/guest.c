// SPDX-License-Identifier: GPL-3.0-or-later

#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// mingw-w64 statically links its own ldexp implementation, so the plain
// symbol never reaches the UCRT. The import slot reference keeps the scaling
// on the imported runtime conversion, which is the behavior under test.
extern double __cdecl (*__imp_ldexp)(double, int);
#define ucrt_ldexp __imp_ldexp

// Original hosted C workload for the UCRT numeric conversions: numeric
// records are parsed with strtod in decimal and hexadecimal forms, scaled
// with ldexp and written as an exact binary-mode report. Malformed or
// out-of-range input is rejected before any report exists.

static const char input_path[] = "hosted-numeric-input.bin";
static const char report_path[] = "hosted-numeric-report.bin";

static int write_input(const char *text) {
    FILE *file = fopen(input_path, "wb");
    if (!file)
        return 0;
    const int written = fputs(text, file);
    const int closed = fclose(file);
    return written != EOF && closed == 0;
}

static int remove_inputs(void) {
    return remove(input_path) == 0;
}

// Records are `value exponent` pairs separated by whitespace: strtod answers
// the decimal or hexadecimal value and ldexp scales it by 2^exponent. Every
// result is exactly representable so the binary report is reproducible.
static int convert_records(void) {
    FILE *input = fopen(input_path, "rb");
    if (!input)
        return 23;
    char content[512];
    const size_t length = fread(content, 1, sizeof(content) - 1, input);
    if (ferror(input) || fclose(input) != 0)
        return 24;
    content[length] = '\0';

    double results[16];
    size_t count = 0;
    char *cursor = content;
    while (*cursor == ' ' || *cursor == '\n')
        ++cursor;
    while (*cursor != '\0') {
        if (count == 16)
            return 25;
        errno = 0;
        char *end = NULL;
        const double value = strtod(cursor, &end);
        if (end == cursor || errno == ERANGE)
            return 22;
        char *after_exponent = NULL;
        const long exponent = strtol(end, &after_exponent, 10);
        if (after_exponent == end || exponent < -2000 || exponent > 2000)
            return 26;
        errno = 0;
        results[count] = ucrt_ldexp(value, (int)exponent);
        if (errno == ERANGE)
            return 27;
        ++count;
        cursor = strchr(end, '\n');
        if (!cursor)
            break;
        while (*cursor == ' ' || *cursor == '\n')
            ++cursor;
    }
    if (count == 0)
        return 28;

    FILE *report = fopen(report_path, "wb");
    if (!report)
        return 29;
    for (size_t index = 0; index < count; ++index) {
        unsigned char bytes[8];
        memcpy(bytes, &results[index], 8);
        if (fwrite(bytes, 1, 8, report) != 8) {
            fclose(report);
            return 30;
        }
    }
    if (fclose(report) != 0)
        return 31;
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 2)
        return 20;
    if (strcmp(argv[1], "valid") == 0) {
        if (!write_input("0.5 3\n1.25 -1\n0x1.8p+2 2\n0x1p-2 4\n"))
            return 21;
    } else if (strcmp(argv[1], "malformed") == 0) {
        if (!write_input("not-a-number 3\n"))
            return 21;
    } else if (strcmp(argv[1], "out-of-range") == 0) {
        if (!write_input("1e9999 0\n"))
            return 21;
    } else {
        return 32;
    }

    const int outcome = convert_records();
    if (!remove_inputs())
        return 33;
    return outcome;
}
