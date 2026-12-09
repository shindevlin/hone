package network.hone.app.ui

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

/**
 * Every app string exists in every app language, with the same placeholders, and no language
 * keeps a key English no longer has. Languages: res/xml/locales_config.xml.
 */
class TranslationsCompleteTest {
    private val res = listOf(File("src/main/res"), File("app/src/main/res")).first { it.isDirectory }
    private val langs = listOf("es", "pt", "fr", "de", "zh", "ar")
    private val placeholder = Regex("""%(\d+\$)?[sdf]""")

    /** name -> sorted placeholders, for every translatable string and plural in a values dir. */
    private fun read(dir: String): Map<String, List<String>> {
        val out = mutableMapOf<String, List<String>>()
        File(res, dir).listFiles { f -> f.name.startsWith("strings") && f.name.endsWith(".xml") }.orEmpty().forEach { f ->
            val doc = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(f)
            for (tag in listOf("string", "plurals", "string-array")) {
                val nodes = doc.getElementsByTagName(tag)
                for (i in 0 until nodes.length) {
                    val e = nodes.item(i) as Element
                    if (e.getAttribute("translatable") == "false") continue
                    val name = e.getAttribute("name")
                    assertTrue("$dir/${f.name}: $name defined twice", name !in out)
                    // Plurals: placeholders of the "other" item.
                    // String arrays: only the item count is compared.
                    if (tag == "string-array") { out[name] = listOf("items=${e.getElementsByTagName("item").length}"); continue }
                    val text = if (tag == "string") e.textContent else (0 until e.getElementsByTagName("item").length)
                        .map { e.getElementsByTagName("item").item(it) as Element }
                        .firstOrNull { it.getAttribute("quantity") == "other" }?.textContent ?: ""
                    out[name] = placeholder.findAll(text).map { it.value }.toList().sorted()
                }
            }
        }
        return out
    }

    @Test fun everyLanguageHasEveryString() {
        val en = read("values")
        assertTrue("no English strings found", en.size > 100)
        val problems = mutableListOf<String>()
        for (lang in langs) {
            val tr = read("values-$lang")
            (en.keys - tr.keys).sorted().forEach { problems += "values-$lang missing $it" }
            (tr.keys - en.keys).sorted().forEach { problems += "values-$lang has stale $it" }
            (en.keys intersect tr.keys).filter { en[it] != tr[it] }.sorted()
                .forEach { problems += "values-$lang $it placeholders ${tr[it]} != English ${en[it]}" }
        }
        assertTrue(problems.take(80).joinToString("\n", "${problems.size} translation problems:\n"), problems.isEmpty())
    }

    @Test fun localesConfigListsAllSeven() {
        val cfg = File(res, "xml/locales_config.xml").readText()
        (listOf("en") + langs).forEach { assertTrue("locales_config.xml lacks $it", "\"$it\"" in cfg) }
    }
}
