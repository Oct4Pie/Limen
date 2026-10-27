/* Private launch selection and conservative cross-process reservations.
 * Each reservation remains charged after failure/exit. No per-object locks.
 * SPDX-License-Identifier: MIT
 */
#ifndef LIMEN_CAPTURE_LAUNCH_H
#define LIMEN_CAPTURE_LAUNCH_H

#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define LIMEN_CAPTURE_LAUNCH_DEVICES 8u
#define LIMEN_CAPTURE_LAUNCH_FOZ_BYTES (512ull * 1024 * 1024)
#define LIMEN_CAPTURE_PROFILE_BYTES (1024u * 1024)

/* Absent mode preserves the original explicit-PID contract. */
static inline int limen_capture_mode(void)
{
    const char *mode = getenv("LIMEN_FOSSILIZE_CAPTURE_MODE");
    if (!mode || !strcmp(mode, "pid")) return 1;
    return !strcmp(mode, "application") ? 2 : 0;
}

static inline int limen_capture_context(void)
{
    const char *session = getenv("LIMEN_MSC_CAPTURE_SESSION");
    const char *appid = getenv("LIMEN_FOSSILIZE_CAPTURE_APPID");
    const char *lane = getenv("LIMEN_FOSSILIZE_CAPTURE_LANE");
    if (!session || strlen(session) != 40 || strncmp(session, "capture-", 8) ||
        !appid || !*appid || !lane ||
        (strcmp(lane, "kosmickrisp") && strcmp(lane, "moltenvk") && strcmp(lane, "lavapipe")))
        return 0;
    for (const char *p = session + 8; *p; ++p)
        if ((*p < '0' || *p > '9') && (*p < 'a' || *p > 'f')) return 0;
    if (!strncmp(appid, "exe-", 4)) {
        if (strlen(appid) != 68) return 0;
        for (const char *p = appid + 4; *p; ++p)
            if ((*p < '0' || *p > '9') && (*p < 'a' || *p > 'f')) return 0;
        return 1;
    }
    if (*appid == '0' || strlen(appid) > 10) return 0;
    uint64_t value = 0;
    for (const char *p = appid; *p; ++p) {
        if (*p < '0' || *p > '9') return 0;
        value = value * 10 + (unsigned)(*p - '0');
    }
    return value && value <= UINT32_MAX;
}

static inline int limen_capture_selected(const char *application)
{
    const char *name = getenv("LIMEN_FOSSILIZE_CAPTURE_APPLICATION");
    const char *pid = getenv("LIMEN_FOSSILIZE_CAPTURE_PID");
    if (!name || !*name || strlen(name) > 4096 ||
        (strcmp(name, "*") && (!application || strcmp(name, application))))
        return 0;
    int mode = limen_capture_mode();
    if (mode == 2) return !pid && limen_capture_context();
    if (mode != 1 || !pid) return 0;
    char current[32];
    snprintf(current, sizeof(current), "%ld", (long)getpid());
    return !strcmp(pid, current);
}

static inline int limen_capture_private_file(int fd)
{
    struct stat info;
    return !fstat(fd, &info) && S_ISREG(info.st_mode) && info.st_uid == getuid() &&
           !(info.st_mode & 0077) && info.st_nlink == 1;
}

static inline int limen_capture_read_exact(int fd, const char *expected, size_t size)
{
    char buffer[256];
    struct stat info;
    if (size > sizeof(buffer) || fstat(fd, &info) || info.st_size != (off_t)size) return 0;
    size_t done = 0;
    while (done < size) {
        ssize_t count = read(fd, buffer + done, size - done);
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) return 0;
        done += (size_t)count;
    }
    return !memcmp(buffer, expected, size);
}

/* The launcher creates this fixed control record in its fresh private root.
 * It binds the shared reservation namespace to the selected launch/title/lane.
 * Same-uid files are not an attestation against deliberate user tampering.
 */
static inline int limen_capture_launch_open(void)
{
    const char *root = getenv("LIMEN_FOSSILIZE_CAPTURE_DIR");
    if (limen_capture_mode() != 2 || !limen_capture_context() || !root || *root != '/')
        return -1;
    int directory = open(root, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    struct stat info;
    if (directory < 0) return -1;
    if (fstat(directory, &info) || info.st_uid != getuid() || (info.st_mode & 0077)) {
        close(directory); return -1;
    }
    int fd = openat(directory, "launch.control", O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) { close(directory); return -1; }
    char expected[256];
    int size = snprintf(expected, sizeof(expected), "limen-capture-v1\n%s\n%s\n%s\n%u\n%llu\n",
                        getenv("LIMEN_MSC_CAPTURE_SESSION"), getenv("LIMEN_FOSSILIZE_CAPTURE_APPID"),
                        getenv("LIMEN_FOSSILIZE_CAPTURE_LANE"), LIMEN_CAPTURE_LAUNCH_DEVICES,
                        (unsigned long long)LIMEN_CAPTURE_LAUNCH_FOZ_BYTES);
    int valid = size > 0 && (size_t)size < sizeof(expected) &&
                limen_capture_private_file(fd) && limen_capture_read_exact(fd, expected, (size_t)size);
    if (close(fd)) valid = 0;
    if (!valid) { close(directory); return -1; }
    return directory;
}

static inline uint32_t limen_capture_reserve(void)
{
    int directory = limen_capture_launch_open();
    if (directory < 0) return 0;
    uint32_t slot = 0;
    for (unsigned i = 1; i <= LIMEN_CAPTURE_LAUNCH_DEVICES; ++i) {
        char name[32];
        snprintf(name, sizeof(name), ".reserve-%u", i);
        int fd = openat(directory, name, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
        if (fd < 0) {
            if (errno == EEXIST) continue;
            break;
        }
        char owner[32];
        int size = snprintf(owner, sizeof(owner), "%ld\n", (long)getpid());
        size_t done = 0;
        while (done < (size_t)size) {
            ssize_t count = write(fd, owner + done, (size_t)size - done);
            if (count < 0 && errno == EINTR) continue;
            if (count <= 0) break;
            done += (size_t)count;
        }
        int valid = done == (size_t)size;
        if (close(fd)) valid = 0;
        if (valid) slot = i;
        /* A partial write also consumes the slot; never refund a reservation. */
        break;
    }
    close(directory);
    return slot;
}

static inline int limen_capture_reservation_owned(int directory, uint32_t slot)
{
    if (!slot || slot > LIMEN_CAPTURE_LAUNCH_DEVICES) return 0;
    char name[32], owner[32];
    snprintf(name, sizeof(name), ".reserve-%u", slot);
    int size = snprintf(owner, sizeof(owner), "%ld\n", (long)getpid());
    int fd = openat(directory, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return 0;
    int valid = limen_capture_private_file(fd) && limen_capture_read_exact(fd, owner, (size_t)size);
    if (close(fd)) valid = 0;
    return valid;
}
#endif
