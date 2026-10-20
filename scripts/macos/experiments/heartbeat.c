// Stand-in for helperd: spawns a child in its process group, then writes
// "<unix-time> <pid> <child-pid>" to the heartbeat file every second.
// On SIGTERM it appends "term <time>" to <heartbeat>.signals, keeps "cleaning up" for 3 s
// (one "cleanup <time>" line per second), then writes "exit <time>" and exits. A missing
// "exit" line means it was killed before finishing, i.e. the grace period was shorter.
#include <fcntl.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern char **environ;

static volatile sig_atomic_t terminating = 0;
static int signal_fd = -1;

static void on_term(int sig) {
	(void)sig;
	terminating = 1;
}

static void log_line(const char *what) {
	char line[64];
	int n = snprintf(line, sizeof line, "%s %ld\n", what, (long)time(NULL));
	if (signal_fd >= 0 && n > 0) write(signal_fd, line, (size_t)n);
}

int main(int argc, char **argv) {
	const char *path = argc > 1 ? argv[1] : "/private/var/tmp/gpuibox-exp-btm/heartbeat";
	char signal_path[1024];
	snprintf(signal_path, sizeof signal_path, "%s.signals", path);
	signal_fd = open(signal_path, O_WRONLY | O_CREAT | O_APPEND, 0644);
	log_line("start");
	signal(SIGTERM, on_term);

	char *child_argv[] = {"/bin/sleep", "1000000", NULL};
	pid_t child = 0;
	posix_spawn(&child, "/bin/sleep", NULL, NULL, child_argv, environ);
	for (;;) {
		if (terminating) {
			log_line("term");
			for (int i = 0; i < 3; i++) {
				sleep(1);
				log_line("cleanup");
			}
			log_line("exit");
			return 0;
		}
		FILE *f = fopen(path, "w");
		if (f) {
			fprintf(f, "%ld %d %d\n", (long)time(NULL), getpid(), child);
			fclose(f);
		}
		sleep(1);
	}
}
