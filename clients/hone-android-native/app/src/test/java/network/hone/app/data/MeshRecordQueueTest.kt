package network.hone.app.data

import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class MeshRecordQueueTest {
    @get:Rule val tmp = TemporaryFolder()

    @Test fun nothingDroppedAcrossRestarts() {
        val f = tmp.newFile("q.jsonl").also { it.delete() }
        MeshRecordQueue(f).apply { (1..5).forEach { add("""{"n":$it}""") } }
        val q = MeshRecordQueue(f)                       // the app was killed and restarted
        assertEquals(5, q.size())
        assertEquals(listOf("""{"n":1}""", """{"n":2}"""), q.peek(2))
        q.add("""{"n":6}""")                             // new records while a batch is being made
        q.remove(2)
        assertEquals((3..6).map { """{"n":$it}""" }, MeshRecordQueue(f).peek(100))
    }

    @Test fun tornLastLineIsFencedOff() {
        val f = tmp.newFile("q.jsonl")
        f.writeText("{\"n\":1}\n{\"n\":")                 // crash mid-write
        MeshRecordQueue(f).add("""{"n":2}""")
        assertEquals(listOf("{\"n\":1}", "{\"n\":", "{\"n\":2}"), MeshRecordQueue(f).peek(10))
    }
}
