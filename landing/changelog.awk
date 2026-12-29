# Render the two GitHub changelogs as a static page, with no request to GitHub at runtime.
function fail(msg) {
    print "changelog: " msg > "/dev/stderr"
    exit 1
}
function html(text) {
    gsub(/&/, "\\&amp;", text)
    gsub(/</, "\\&lt;", text)
    gsub(/>/, "\\&gt;", text)
    return spans(spans(text, "\140", "code"), "\\*\\*", "strong")
}
function spans(text,mark,tag,   parts,n,i,result) {
    n = split(text, parts, mark)
    if (n % 2 == 0) fail("unclosed " tag " span")
    result = parts[1]
    for (i=2; i<=n; i+=2) result = result "<" tag ">" parts[i] "</" tag ">" parts[i+1]
    return result
}
function translated(ru,en) {
    if (!ru || !en) fail("missing translation")
    return "<span lang=\"ru\">" html(ru) "</span><span lang=\"en\">" html(en) "</span>"
}
function render(i,   v,prev,base,k) {
    v = tag["ru",i]
    prev = tag["ru",i+1]
    base = "https://github.com/kirchik95/fleet"
    if (v != tag["en",i] || dates["ru",i] != dates["en",i]) fail("different versions or dates")
    if (!size["ru",i] || size["ru",i] != size["en",i]) fail("bullet mismatch in " v)
    print "<article id=\"" v "\" class=\"release" (v=="v0.10.0" ? " with-preview" : "") "\" aria-labelledby=\"title-" v "\">"
    print "<div class=\"stamp\"><a href=\"#" v "\">" v "</a>"
    if (i==1) print "<span class=\"latest\">" translated("Новая версия","Latest") "</span>"
    print "<time datetime=\"" dates["ru",i] "\">" dates["ru",i] "</time></div>"
    print "<div class=\"notes\"><h2 id=\"title-" v "\">" translated(title["ru",i],title["en",i]) "</h2><ul>"
    for (k=1; k<=size["ru",i]; k++)
        print "<li>" translated(note["ru",i,k],note["en",i,k]) "</li>"
    print "</ul><div class=\"more\"><a class=\"line\" href=\"" base "/releases/tag/" v "\">" translated("Выпуск на GitHub ↗","GitHub release ↗") "</a>"
    if (v=="v0.34.0" || v=="v0.35.0") print "<a class=\"line\" data-home href=\"../#forecast\">" translated("Прогноз в галерее","See forecast screenshots") "</a>"
    if (prev) print "<a class=\"line\" href=\"" base "/compare/" prev "..." v "\">" translated("Сравнить с " prev,"Compare with " prev) "</a>"
    print "</div></div>"
    if (v=="v0.10.0") {
        print "<figure class=\"menu-preview\"><img id=\"menu-shot\" width=\"1158\" height=\"1728\" src=\"../docs/screenshots/menu-bar-popover-light.webp?v=" version "\" alt=\"Fleet jobs grouped by project in the macOS menu\">"
        print "<figcaption>" translated("Меню macOS · по проектам","macOS menu · by project") "</figcaption></figure>"
    }
    print "</article>"
}
FILENAME ~ /\.md$/ {
    lang = FILENAME ~ /\.ru.md$/ ? "ru" : "en"
    if (/^## \[v/) {
        v = substr($2,2,index($2,"]")-2)
        if (v !~ /^v[0-9]+\.[0-9]+\.[0-9]+$/ || index($2,"/releases/tag/" v ")")==0) fail("invalid release link")
        if (seen[lang,v]++) fail("duplicate release " v)
        i = ++count[lang]
        tag[lang,i] = v
        dates[lang,i] = $NF
    } else if (/^### /) title[lang,i] = substr($0,5)
    else if (/^- /) {
        k = ++size[lang,i]
        note[lang,i,k] = substr($0,3)
    }
    next
}
FILENAME == "index.html" {
    if (/<svg class="symbols"/) capture=1
    if (capture) {
        sub(/src="fleet.svg"/,"src=\"../fleet.svg\"")
        if (/<a [^>]*href="#/) sub(/href="#/,"data-home href=\"../#")
        sub(/href="changelog\/"/,"aria-current=\"page\" href=\"#top\"")
        sub(/href="docs\/"/,"href=\"../docs/\"")
        header = header $0 "\n"
    }
    if (/<\/header>/) capture=0
    next
}
/<!-- shared-header -->/ {
    if (!header || !count["ru"] || count["ru"] != count["en"] || tag["ru",1] != "v" version) fail("latest version mismatch")
    printf "%s", header
    next
}
/<!-- versions -->/ {
    for (j=2; j<=count["ru"]; j++) print "<option value=\"" tag["ru",j] "\">" tag["ru",j] "</option>"
    next
}
/<!-- entries -->/ {
    for (j=1; j<=count["ru"]; j++) render(j)
    next
}
{ gsub(/@VERSION@/,version); print }
