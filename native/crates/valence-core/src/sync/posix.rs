//! Node's `path.posix` functions the m3u code relies on, ported line for line (`normalize`,
//! `join`, `relative`, `dirname`). `resolve` uses a virtual working directory of `/`
//! (library-relative paths never climb above the root). All separators and dots are ASCII, so
//! byte indexing never splits a character.

fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let p = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length: isize = 0;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code: u8 = 0;
    let mut i: isize = 0;
    while i <= p.len() as isize {
        if (i as usize) < p.len() {
            code = p[i as usize];
        } else if code == b'/' {
            break;
        } else {
            code = b'/';
        }
        if code == b'/' {
            if last_slash == i - 1 || dots == 1 {
                // noop
            } else if dots == 2 {
                let rb = res.as_bytes();
                if rb.len() < 2 || last_segment_length != 2 || rb[rb.len() - 1] != b'.' || rb[rb.len() - 2] != b'.' {
                    if res.len() > 2 {
                        match res.rfind('/') {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(idx) => {
                                res.truncate(idx);
                                last_segment_length = res.len() as isize - 1 - res.rfind('/').map(|x| x as isize).unwrap_or(-1);
                            }
                        }
                        last_slash = i;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    res.push_str(if res.is_empty() { ".." } else { "/.." });
                    last_segment_length = 2;
                }
            } else {
                let seg = &path[(last_slash + 1) as usize..i as usize];
                if res.is_empty() {
                    res = seg.to_string();
                } else {
                    res.push('/');
                    res.push_str(seg);
                }
                last_segment_length = i - last_slash - 1;
            }
            last_slash = i;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    res
}

pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let is_absolute = p.starts_with('/');
    let trailing = p.ends_with('/');
    let mut path = normalize_string(p, !is_absolute);
    if path.is_empty() {
        if is_absolute {
            return "/".into();
        }
        return if trailing { "./".into() } else { ".".into() };
    }
    if trailing {
        path.push('/');
    }
    if is_absolute { format!("/{path}") } else { path }
}

pub fn join(parts: &[&str]) -> String {
    let non_empty: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    if non_empty.is_empty() {
        return ".".into();
    }
    normalize(&non_empty.join("/"))
}

pub fn resolve(parts: &[&str]) -> String {
    let mut resolved = String::new();
    let mut absolute = false;
    let mut i = parts.len() as isize - 1;
    while i >= -1 && !absolute {
        let path = if i >= 0 { parts[i as usize] } else { "/" };
        i -= 1;
        if path.is_empty() {
            continue;
        }
        resolved = format!("{path}/{resolved}");
        absolute = path.starts_with('/');
    }
    let resolved = normalize_string(&resolved, !absolute);
    if absolute {
        format!("/{resolved}")
    } else if resolved.is_empty() {
        ".".into()
    } else {
        resolved
    }
}

pub fn relative(from_in: &str, to_in: &str) -> String {
    if from_in == to_in {
        return String::new();
    }
    let from = resolve(&[from_in]);
    let to = resolve(&[to_in]);
    if from == to {
        return String::new();
    }
    let f = from.as_bytes();
    let t = to.as_bytes();
    let from_start = 1usize;
    let from_end = f.len();
    let from_len = from_end - from_start;
    let to_start = 1usize;
    let to_len = t.len() - to_start;
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0usize;
    while i < length {
        let fc = f[from_start + i];
        if fc != t[to_start + i] {
            break;
        } else if fc == b'/' {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i == length {
        if to_len > length {
            if t[to_start + i] == b'/' {
                return to[to_start + i + 1..].to_string();
            }
            if i == 0 {
                return to[to_start + i..].to_string();
            }
        } else if from_len > length {
            if f[from_start + i] == b'/' {
                last_common_sep = i as isize;
            } else if i == 0 {
                last_common_sep = 0;
            }
        }
    }
    let mut out = String::new();
    let mut j = (from_start as isize + last_common_sep + 1) as usize;
    while j <= from_end {
        if j == from_end || f[j] == b'/' {
            out.push_str(if out.is_empty() { ".." } else { "/.." });
        }
        j += 1;
    }
    let tail_start = (to_start as isize + last_common_sep) as usize;
    format!("{out}{}", &to[tail_start..])
}

pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".into();
    }
    let b = path.as_bytes();
    let has_root = b[0] == b'/';
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut i = b.len() as isize - 1;
    while i >= 1 {
        if b[i as usize] == b'/' {
            if !matched_slash {
                end = i;
                break;
            }
        } else {
            matched_slash = false;
        }
        i -= 1;
    }
    if end == -1 {
        return if has_root { "/".into() } else { ".".into() };
    }
    if has_root && end == 1 {
        return "//".into();
    }
    path[..end as usize].to_string()
}
