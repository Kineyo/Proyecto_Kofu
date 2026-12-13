#include <cctype>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#ifdef _WIN32
#define KOFU_API __declspec(dllexport)
#else
#define KOFU_API __attribute__((visibility("default")))
#endif

namespace {

char* alloc_cstr(const std::string& s) {
    char* out = static_cast<char*>(std::malloc(s.size() + 1));
    if (!out) {
        return nullptr;
    }
    if (!s.empty()) {
        std::memcpy(out, s.data(), s.size());
    }
    out[s.size()] = '\0';
    return out;
}

bool is_ascii_ws(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}

std::string trim_ascii_ws(const std::string& s) {
    size_t start = 0;
    while (start < s.size() && is_ascii_ws(s[start])) {
        ++start;
    }
    size_t end = s.size();
    while (end > start && is_ascii_ws(s[end - 1])) {
        --end;
    }
    return s.substr(start, end - start);
}

bool iequals_at(const std::string& s, size_t pos, const char* lit, size_t lit_len) {
    if (pos + lit_len > s.size()) {
        return false;
    }
    for (size_t i = 0; i < lit_len; ++i) {
        unsigned char a = static_cast<unsigned char>(s[pos + i]);
        unsigned char b = static_cast<unsigned char>(lit[i]);
        if (std::tolower(a) != std::tolower(b)) {
            return false;
        }
    }
    return true;
}

size_t find_ci(const std::string& s, size_t start, const char* lit, size_t lit_len) {
    if (lit_len == 0 || start + lit_len > s.size()) {
        return std::string::npos;
    }
    for (size_t i = start; i + lit_len <= s.size(); ++i) {
        if (iequals_at(s, i, lit, lit_len)) {
            return i;
        }
    }
    return std::string::npos;
}

std::string strip_think_tags_impl(const char* input) {
    if (!input) {
        return "";
    }
    std::string s(input);
    std::string out;
    out.reserve(s.size());

    constexpr const char* OPEN_TAG = "<think>";
    constexpr size_t OPEN_LEN = 7;
    constexpr const char* CLOSE_TAG = "</think>";
    constexpr size_t CLOSE_LEN = 8;

    size_t i = 0;
    while (i < s.size()) {
        if (s[i] == '<' && iequals_at(s, i, OPEN_TAG, OPEN_LEN)) {
            size_t close_pos = find_ci(s, i + OPEN_LEN, CLOSE_TAG, CLOSE_LEN);
            if (close_pos == std::string::npos) {
                // Unclosed <think>... tail: discard remainder.
                break;
            }
            i = close_pos + CLOSE_LEN;
            continue;
        }
        out.push_back(s[i]);
        ++i;
    }
    return trim_ascii_ws(out);
}

bool find_balanced_json(const std::string& s, size_t start_from, std::string& result) {
    std::vector<char> stack;
    for (size_t i = start_from; i < s.size(); ++i) {
        if (s[i] != '{' && s[i] != '[') {
            continue;
        }
        stack.clear();
        bool in_string = false;
        bool escaped = false;
        bool valid = true;

        for (size_t j = i; j < s.size(); ++j) {
            char c = s[j];
            if (in_string) {
                if (escaped) {
                    escaped = false;
                } else if (c == '\\') {
                    escaped = true;
                } else if (c == '"') {
                    in_string = false;
                }
                continue;
            }
            if (c == '"') {
                in_string = true;
            } else if (c == '{' || c == '[') {
                stack.push_back(c);
            } else if (c == '}' || c == ']') {
                if (stack.empty()) {
                    valid = false;
                    break;
                }
                char top = stack.back();
                if ((c == '}' && top != '{') || (c == ']' && top != '[')) {
                    valid = false;
                    break;
                }
                stack.pop_back();
                if (stack.empty()) {
                    result = s.substr(i, j - i + 1);
                    return true;
                }
            }
        }
        if (!valid) {
            continue;
        }
    }
    return false;
}

bool is_windows_reserved_stem(const std::string& stem) {
    if (stem.empty() || stem.size() > 4) {
        return false;
    }
    std::string up;
    up.reserve(stem.size());
    for (char c : stem) {
        up.push_back(static_cast<char>(std::toupper(static_cast<unsigned char>(c))));
    }
    if (up == "CON" || up == "PRN" || up == "AUX" || up == "NUL") {
        return true;
    }
    if (up.size() == 4 &&
        (up.compare(0, 3, "COM") == 0 || up.compare(0, 3, "LPT") == 0) &&
        up[3] >= '1' && up[3] <= '9') {
        return true;
    }
    return false;
}

}  // namespace

extern "C" {

KOFU_API void kofu_free_string(char* ptr) {
    std::free(ptr);
}

KOFU_API char* kofu_strip_think_tags(const char* input) {
    return alloc_cstr(strip_think_tags_impl(input));
}

KOFU_API char* kofu_extract_json(const char* input) {
    if (!input) {
        return alloc_cstr("");
    }
    // 1. Strip <think>...</think> blocks and trim
    std::string stripped = strip_think_tags_impl(input);
    if (stripped.empty()) {
        return alloc_cstr("");
    }

    // 2. Check fenced ```json ... ``` or ``` ... ``` block
    // Avoid misinterpreting triple backticks inside an already-raw JSON string literal
    bool starts_with_json = (stripped[0] == '{' || stripped[0] == '[');
    size_t fence_pos = stripped.find("```");
    if (fence_pos != std::string::npos && (!starts_with_json || fence_pos == 0)) {
        size_t pos = fence_pos + 3;
        if (iequals_at(stripped, pos, "json", 4) &&
            (pos + 4 == stripped.size() ||
             !std::isalnum(static_cast<unsigned char>(stripped[pos + 4])))) {
            pos += 4;
        }
        while (pos < stripped.size() && is_ascii_ws(stripped[pos])) {
            ++pos;
        }
        std::string extracted;
        if (find_balanced_json(stripped, pos, extracted)) {
            return alloc_cstr(extracted);
        }
        size_t close_fence = stripped.find("```", pos);
        if (close_fence != std::string::npos) {
            return alloc_cstr(trim_ascii_ws(stripped.substr(pos, close_fence - pos)));
        }
    }

    // 3. Scan for first balanced {...} or [...]
    std::string balanced;
    if (find_balanced_json(stripped, 0, balanced)) {
        return alloc_cstr(balanced);
    }

    // 4. Fallback to trimmed input
    return alloc_cstr(stripped);
}

KOFU_API char* kofu_clean_text(const char* input) {
    if (!input) {
        return alloc_cstr("");
    }
    const size_t len = std::strlen(input);
    std::string out;
    out.reserve(len);

    bool last_was_space = false;
    for (size_t i = 0; i < len; ++i) {
        unsigned char c = static_cast<unsigned char>(input[i]);
        // UTF-8 C1 control bytes U+0080..U+009F => 0xC2 0x80..0x9F
        if (c == 0xC2 && i + 1 < len) {
            unsigned char next = static_cast<unsigned char>(input[i + 1]);
            if (next >= 0x80 && next <= 0x9F) {
                ++i;
                continue;
            }
        }
        // Control chars: 0x00-0x08, 0x0B, 0x0C, 0x0E-0x1F, 0x7F
        if (c <= 0x08 || c == 0x0B || c == 0x0C || (c >= 0x0E && c <= 0x1F) || c == 0x7F) {
            continue;
        }
        if (c == ' ' || c == '\t') {
            if (!last_was_space) {
                out.push_back(' ');
                last_was_space = true;
            }
            continue;
        }
        last_was_space = false;
        out.push_back(static_cast<char>(c));
    }

    return alloc_cstr(trim_ascii_ws(out));
}

KOFU_API char* kofu_sanitize_filename(const char* input) {
    if (!input || input[0] == '\0') {
        return alloc_cstr("documento_kofu");
    }

    std::string s(input);
    size_t last_sep = s.find_last_of("/\\");
    std::string base = (last_sep == std::string::npos) ? s : s.substr(last_sep + 1);

    std::string clean;
    clean.reserve(base.size());
    for (unsigned char c : base) {
        if (c < 0x20 || c == '<' || c == '>' || c == ':' || c == '"' ||
            c == '/' || c == '\\' || c == '|' || c == '?' || c == '*') {
            clean.push_back('_');
        } else {
            clean.push_back(static_cast<char>(c));
        }
    }

    size_t start = 0;
    while (start < clean.size() && (clean[start] == ' ' || clean[start] == '.')) {
        ++start;
    }
    size_t end = clean.size();
    while (end > start && (clean[end - 1] == ' ' || clean[end - 1] == '.')) {
        --end;
    }
    std::string trimmed = clean.substr(start, end - start);

    if (trimmed.empty()) {
        return alloc_cstr("documento_kofu");
    }

    size_t dot_pos = trimmed.rfind('.');
    std::string stem = (dot_pos == std::string::npos) ? trimmed : trimmed.substr(0, dot_pos);
    if (is_windows_reserved_stem(stem)) {
        trimmed.insert(trimmed.begin(), '_');
    }

    if (trimmed.size() > 255) {
        size_t cut = 255;
        while (cut > 0 && (static_cast<unsigned char>(trimmed[cut]) & 0xC0) == 0x80) {
            --cut;
        }
        trimmed.resize(cut);
        if (trimmed.empty()) {
            return alloc_cstr("documento_kofu");
        }
    }

    return alloc_cstr(trimmed);
}

}  // extern "C"
