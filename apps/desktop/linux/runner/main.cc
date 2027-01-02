#include "my_application.h"

#include <pwd.h>
#include <unistd.h>

int main(int argc, char** argv) {
  // Match std::env::home_dir when the launcher did not export HOME.
  if (!g_getenv("HOME")) {
    const auto* user = getpwuid(getuid());
    if (user && user->pw_dir) g_setenv("HOME", user->pw_dir, FALSE);
  }
  g_autoptr(MyApplication) app = my_application_new();
  return g_application_run(G_APPLICATION(app), argc, argv);
}
