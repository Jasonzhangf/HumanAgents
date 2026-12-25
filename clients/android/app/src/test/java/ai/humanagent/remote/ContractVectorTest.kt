package ai.humanagent.remote

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

class ContractVectorTest {
    @Test
    fun endpointNormalizationMatchesSharedVectors() {
        val vectorFile = File("../../shared-bridge/contract-vectors.v1.json")
        val root = JSONObject(vectorFile.readText())
        assertEquals(1, root.getInt("protocolVersion"))
        val rows = root.getJSONArray("endpointNormalization")
        for (i in 0 until rows.length()) {
            val row = rows.getJSONObject(i)
            val actual = EndpointStore.normalize(row.getString("input"))
            if (row.has("expected")) {
                assertEquals(row.getString("expected"), actual)
            } else {
                assertNull(actual)
            }
        }
        val bootstrap = root.getJSONObject("bootstrapV1")
        val js = NativeBridge.bootstrapJs("http://127.0.0.1:10086")
        val required = bootstrap.getJSONArray("requiredKeys")
        for (i in 0 until required.length()) {
            assertTrue(js.contains("\"${required.getString(i)}\""))
        }
        val caps = bootstrap.getJSONArray("capabilities")
        for (i in 0 until caps.length()) {
            assertTrue(js.contains(caps.getString(i)))
        }
        assertTrue(js.contains("\"platform\": \"android\""))
    }
}
