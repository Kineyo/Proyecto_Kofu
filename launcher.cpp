#include <cstdlib>
#include <filesystem>
#include <iostream>
#include <string>
#include <vector>
#ifndef _WIN32
#include <sys/wait.h>
#endif

namespace fs = std::filesystem;

namespace {

std::string quote_arg(const std::string& arg) {
#ifdef _WIN32
    std::string out = "\"";
    for (char c : arg) {
        if (c == '"') out += "\\\"";
        else out += c;
    }
    out += "\"";
    return out;
#else
    std::string out = "'";
    for (char c : arg) {
        if (c == '\'') out += "'\\''";
        else out += c;
    }
    out += "'";
    return out;
#endif
}

void prepend_library_paths(const fs::path& exe_dir) {
#ifdef _WIN32
    const char* env_name = "PATH";
    const std::string sep = ";";
#elif defined(__APPLE__)
    const char* env_name = "DYLD_LIBRARY_PATH";
    const std::string sep = ":";
#else
    const char* env_name = "LD_LIBRARY_PATH";
    const std::string sep = ":";
#endif

    const std::string prefix =
        (exe_dir / "bin").string() + sep + (exe_dir / "native").string();
    const char* current = std::getenv(env_name);
    std::string updated = prefix;
    if (current != nullptr && current[0] != '\0') {
        updated += sep;
        updated += current;
    }

#ifdef _WIN32
    _putenv_s(env_name, updated.c_str());
#else
    setenv(env_name, updated.c_str(), 1);
#endif
}

}  // namespace

int main(int argc, char* argv[]) {
    fs::path exe_dir = fs::current_path();
    if (argc > 0 && argv[0] != nullptr) {
        std::error_code ec;
        fs::path resolved = fs::weakly_canonical(fs::path(argv[0]), ec);
        if (!ec && resolved.has_parent_path() && !resolved.parent_path().empty()) {
            exe_dir = resolved.parent_path();
        }
    }

    std::error_code ec;
    fs::current_path(exe_dir, ec);
    prepend_library_paths(exe_dir);

    std::string extra_args;
    for (int i = 1; i < argc; ++i) {
        extra_args += " ";
        extra_args += quote_arg(argv[i]);
    }

#ifdef _WIN32
    fs::path bundled_bin = exe_dir / "kofu.exe";
    fs::path dist_bin = exe_dir / "dist" / "kofu" / "kofu.exe";
    fs::path venv_py = exe_dir / "env" / "Scripts" / "python.exe";
    std::string fallback_py = "python";
#else
    fs::path bundled_bin = exe_dir / "kofu";
    fs::path dist_bin = exe_dir / "dist" / "kofu" / "kofu";
    fs::path venv_py = exe_dir / "env" / "bin" / "python";
    std::string fallback_py = "python3";
#endif

    std::string cmd;
    if (fs::exists(bundled_bin, ec) && fs::is_regular_file(bundled_bin, ec)) {
        cmd = quote_arg(bundled_bin.string()) + extra_args;
    } else if (fs::exists(dist_bin, ec) && fs::is_regular_file(dist_bin, ec)) {
        cmd = quote_arg(dist_bin.string()) + extra_args;
    } else if (fs::exists(venv_py, ec) && fs::is_regular_file(venv_py, ec)) {
        cmd = quote_arg(venv_py.string()) + " " + quote_arg((exe_dir / "main.py").string()) + extra_args;
    } else {
        cmd = fallback_py + " " + quote_arg((exe_dir / "main.py").string()) + extra_args;
    }

    int code = std::system(cmd.c_str());
    if (code == -1) {
        std::cerr << "Error ejecutando Kofu: " << cmd << "\n";
        return 1;
    }
#ifdef _WIN32
    return code;
#else
    if (WIFEXITED(code)) {
        return WEXITSTATUS(code);
    }
    return 1;
#endif
}
