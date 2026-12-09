package network.hone.app.ui.screens

import network.hone.app.birds.Collection
import network.hone.app.birds.Catches

import android.content.Intent
import android.net.Uri
import android.text.format.DateUtils
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.FlutterDash
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import network.hone.app.R
import network.hone.app.birds.Birds
import network.hone.app.birds.BirdsSync
import org.json.JSONArray
import org.json.JSONObject
import network.hone.app.birds.MySpecies
import network.hone.app.birds.SpeciesImage
import network.hone.app.sound.SoundSensing
import network.hone.app.ui.theme.*

/** Birds heard by this phone, the public feed and maps (the last two arrive with the indexer). */
@Composable
fun BirdsScreen() {
    val ctx = LocalContext.current
    val live by SoundSensing.live.collectAsStateWithLifecycle()
    var tab by remember { mutableIntStateOf(0) }
    var open by remember { mutableStateOf<String?>(null) }
    var mine by remember { mutableStateOf<List<MySpecies>>(emptyList()) }
    var around by remember { mutableStateOf<List<BirdsSync.Around>?>(null) }
    LaunchedEffect(Unit) { around = withContext(Dispatchers.IO) { BirdsSync.around(ctx.applicationContext) } }
    // Reload when a new detection arrives.
    LaunchedEffect(live.recent.firstOrNull()?.atMs, live.reportsStored) {
        mine = withContext(Dispatchers.IO) { Birds.mySpecies(ctx) }
    }

    LaunchedEffect(Unit) { withContext(Dispatchers.IO) { BirdsSync.syncNow(ctx.applicationContext) } }

    open?.let { latin ->
        BackHandler { open = null }
        val m = mine.firstOrNull { it.latin == latin }
        if (tab == 0 && m != null) SpeciesDetail(m, around) { open = null } else PublicDetail(latin) { open = null }
        return
    }

    Column(Modifier.fillMaxSize().padding(horizontal = 20.dp).padding(top = 24.dp)) {
        Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_collection), style = MaterialTheme.typography.headlineMedium)
        Spacer(Modifier.height(4.dp))
        Text(
            if (mine.isEmpty()) androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_collection_empty) else
                androidx.compose.ui.res.pluralStringResource(network.hone.app.R.plurals.orn_collection_kinds, mine.count { !it.rare }, mine.count { !it.rare }) +
                    " · " + androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_collection_caught, remember(mine) { Catches.all(ctx).size }),
            style = MaterialTheme.typography.bodyMedium, color = HoneTextDim,
        )
        Spacer(Modifier.height(12.dp))
        TabRow(selectedTabIndex = tab, containerColor = MaterialTheme.colorScheme.background) {
            listOf(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_tab_mine),
                androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_tab_around),
                androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_tab_everyone),
                androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_tab_map)).forEachIndexed { i, t ->
                Tab(selected = tab == i, onClick = { tab = i }, text = { network.hone.app.ui.FitText(t) })
            }
        }
        Spacer(Modifier.height(12.dp))
        when (tab) {
            0 -> MineList(mine, around, enabled = live.enabled) { open = it }
            1 -> AroundHere { open = it }
            2 -> EveryoneList { open = it }
            else -> BirdMap()
        }
    }
}

@Composable
private fun MineList(mine: List<MySpecies>, around: List<BirdsSync.Around>?, enabled: Boolean, onOpen: (String) -> Unit) {
    val ctx = LocalContext.current
    if (mine.isEmpty()) {
        Text(
            stringResource(if (enabled) R.string.brd_mine_listening else R.string.brd_mine_off),
            style = MaterialTheme.typography.bodyMedium, color = HoneTextFaint,
        )
        return
    }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_shiny_why),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        }
        items(mine.distinctBy { it.latin }, key = { it.latin }) { s ->
            val card = remember(s.latin, s.count, around) { Collection.card(ctx, s.latin, around) }
            Row(
                Modifier.fillMaxWidth()
                    .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
                    .clickable { onOpen(s.latin) }
                    .padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SpeciesThumb(s.latin, 64)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Names(s.latin, s.english)
                    if (!s.rare) RarityLine(card)
                    Text((if (s.rare) androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_unlikely_review) + " · " else "") +
                        (if (card.caught > 0) stringResource(R.string.brd_row_heard_caught, s.count, ago(s.last), card.caught)
                        else stringResource(R.string.brd_row_heard, s.count, ago(s.last))),
                        style = MaterialTheme.typography.labelSmall, color = if (s.rare) OrnAlarm else HoneTextDim)
                }
            }
        }
    }
}

/** Shared scores for this area: every phone and camera nearby adds to them. */
@Composable
private fun AroundHere(onOpen: (String) -> Unit) {
    val ctx = LocalContext.current
    var rows by remember { mutableStateOf<List<BirdsSync.Around>?>(null) }
    var loaded by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) { rows = withContext(Dispatchers.IO) { BirdsSync.around(ctx.applicationContext) }; loaded = true }
    val r = rows
    if (!loaded) { Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_around_loading), color = HoneTextFaint); return }
    if (r == null) { Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_around_offline), color = HoneTextFaint); return }
    if (r.isEmpty()) { Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_around_empty), color = HoneTextFaint); return }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.bd_around_intro),
                style = MaterialTheme.typography.bodySmall, color = HoneTextDim)
        }
        items(r.distinctBy { it.latin }, key = { it.latin }) { s ->
            Row(
                Modifier.fillMaxWidth()
                    .background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
                    .clickable { onOpen(s.latin) }
                    .padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                SpeciesThumb(s.latin, 48)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Names(s.latin, runCatching { Birds.english(ctx, s.latin) }.getOrNull())
                    Text(statusWord(s.status), style = MaterialTheme.typography.labelMedium,
                        color = if (s.status == "Regular here" || s.status == "Heard recently") HoneGreen else HoneTextDim)
                }
            }
        }
    }
}

@Composable
private fun Names(latin: String, english: String?) {
    Text(english ?: latin, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
    if (english != null) Text(latin, style = MaterialTheme.typography.bodySmall, fontStyle = FontStyle.Italic, color = HoneTextDim)
}

@Composable
private fun SpeciesThumb(latin: String, size: Int) {
    val ctx = LocalContext.current
    val img by produceState<SpeciesImage?>(null, latin) { value = withContext(Dispatchers.IO) { Birds.image(ctx, latin) } }
    val bmp = remember(img) { img?.let { Birds.bitmap(it.file, size * 3) } }
    Box(Modifier.size(size.dp).clip(RoundedCornerShape(12.dp)).background(MaterialTheme.colorScheme.surfaceVariant),
        contentAlignment = Alignment.Center) {
        if (bmp != null) Image(bmp.asImageBitmap(), null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
        else Icon(Icons.Filled.FlutterDash, null, tint = HoneTextFaint)
    }
}

@Composable
private fun SpeciesDetail(s: MySpecies, around: List<BirdsSync.Around>?, onBack: () -> Unit) {
    val ctx = LocalContext.current
    val card = remember(s.latin, s.count, around) { Collection.card(ctx, s.latin, around) }
    val img by produceState<SpeciesImage?>(null, s.latin) { value = withContext(Dispatchers.IO) { Birds.image(ctx, s.latin) } }
    val bmp = remember(img) { img?.let { Birds.bitmap(it.file, 1080) } }
    var photos by remember { mutableStateOf(Birds.myPhotos(ctx, s.latin)) }
    var verdicts by remember { mutableStateOf(Birds.labels(ctx)) }
    var confirm by remember { mutableStateOf<Uri?>(null) }
    var camera by remember { mutableStateOf(false) }
    var shot by remember { mutableStateOf<Pair<android.graphics.Bitmap, JSONObject>?>(null) }
    if (camera) {
        BackHandler { camera = false }
        BirdCamera(onDone = { b, ev -> shot = b to ev; camera = false }, onCancel = { camera = false })
        return
    }
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.PickVisualMedia()) { uri -> confirm = uri }

    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item {
            Row(Modifier.padding(top = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.fw_back)) }
                Column { Names(s.latin, s.english) }
            }
        }
        item {
            if (bmp != null) {
                // Whole photo (no crop): box follows the photo's aspect, clamped so very tall
                // portraits stay on screen; Fit letterboxes anything outside the clamp.
                val ratio = (bmp.width.toFloat() / bmp.height.coerceAtLeast(1)).coerceIn(0.75f, 2.5f)
                Image(bmp.asImageBitmap(), null, contentScale = ContentScale.Fit,
                    modifier = Modifier.fillMaxWidth().aspectRatio(ratio).clip(RoundedCornerShape(16.dp))
                        .background(MaterialTheme.colorScheme.surfaceVariant))
                img?.let {
                    Text(photoCredit(it),
                        style = MaterialTheme.typography.labelSmall, color = HoneTextFaint,
                        modifier = Modifier.clickable {
                            if (it.pageUrl.isNotEmpty()) ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(it.pageUrl)))
                        })
                }
            }
        }
        item {
            Text(if (card.caught > 0) stringResource(R.string.brd_detail_heard_caught, s.count, ago(s.first), ago(s.last), card.caught)
                else stringResource(R.string.brd_detail_heard, s.count, ago(s.first), ago(s.last)),
                style = MaterialTheme.typography.bodyMedium)
            if (!s.rare) RarityLine(card)
        }
        item { CallPlayer(s.latin) }
        item { WhereHeard(s) }
        item { WeekStrip(s) }
        item {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_naming_note, s.english ?: s.latin),
                style = MaterialTheme.typography.bodySmall, color = HoneTextDim)
        }
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.brd_your_photos), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f))
                OutlinedButton(onClick = {
                    picker.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
                }) { Text(stringResource(R.string.brd_from_gallery)) }
                Spacer(Modifier.width(6.dp))
                Button(onClick = { camera = true }) { Text(stringResource(R.string.brd_take_photo)) }
            }
        }
        if (photos.isNotEmpty()) item {
            LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                items(photos, key = { it.file.path }) { p ->
                    val b = remember(p.file) { Birds.bitmap(p.file, 300) }
                    Column {
                        if (b != null) Image(b.asImageBitmap(), null, contentScale = ContentScale.Crop,
                            modifier = Modifier.size(110.dp).clip(RoundedCornerShape(10.dp)))
                        Text(photoStatus(p.status), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                    }
                }
            }
        }
        item {
            Text(stringResource(R.string.brd_history), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            val (yes, no) = remember(verdicts) { Birds.trainingCounts(ctx) }
            Text(stringResource(R.string.brd_history_note, yes, no),
                style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        }
        items(s.history.distinctBy { it.t }.take(200), key = { "h-${it.t}" }) { h ->
            val v = verdicts["${h.t}|${h.name}"]
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("${DateUtils.formatDateTime(ctx, h.t, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME)} · ${confidenceWord(h.conf, s.rare)}" +
                    (if (h.rare && !s.rare) " · " + stringResource(R.string.orn_unlikely_here) else ""),
                    style = MaterialTheme.typography.bodySmall, color = HoneTextDim, modifier = Modifier.weight(1f))
                FilterChip(selected = v == true, onClick = {
                    Birds.label(ctx, h, true); verdicts = Birds.labels(ctx)
                }, label = { Text(stringResource(R.string.brd_yes_sure)) }, modifier = Modifier.padding(end = 6.dp))
                FilterChip(selected = v == false, onClick = {
                    Birds.label(ctx, h, false); verdicts = Birds.labels(ctx)
                }, label = { Text(stringResource(R.string.brd_no_sure)) })
            }
        }
        item { Spacer(Modifier.height(24.dp)) }
    }

    shot?.let { (bmp, ev) ->
        UflDialog(name = s.english ?: s.latin, onCancel = { shot = null }) { agreedMs ->
            Birds.addPhoto(ctx, s.latin, bmp, agreedMs, ev); photos = Birds.myPhotos(ctx, s.latin); shot = null
            Thread { BirdsSync.syncNow(ctx.applicationContext) }.start()
        }
    }
    confirm?.let { uri ->
        UflDialog(name = s.english ?: s.latin, onCancel = { confirm = null }) { agreedMs ->
            Birds.addPhoto(ctx, s.latin, uri, agreedMs); photos = Birds.myPhotos(ctx, s.latin); confirm = null
            Thread { BirdsSync.syncNow(ctx.applicationContext) }.start()
        }
    }
}

const val UFL_URL = "https://github.com/shindevlin/hone/blob/main/LICENSE"

/** Photo submission: the user must tick the UFL box, then press Agree. */
@Composable
private fun UflDialog(name: String, onCancel: () -> Unit, onAgree: (Long) -> Unit) {
    val ctx = LocalContext.current
    var ticked by remember { mutableStateOf(false) }
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(stringResource(R.string.brd_ufl_title)) },
        text = {
            Column {
                Text(stringResource(R.string.brd_ufl_body, name),
                    style = MaterialTheme.typography.bodySmall)
                Spacer(Modifier.height(6.dp))
                Text(stringResource(R.string.brd_ufl_read), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.clickable { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(UFL_URL))) })
                Spacer(Modifier.height(10.dp))
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.clickable { ticked = !ticked }) {
                    Checkbox(ticked, { ticked = it })
                    Text(stringResource(R.string.brd_ufl_tick), style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = { TextButton(enabled = ticked, onClick = { onAgree(System.currentTimeMillis()) }) { Text(stringResource(R.string.brd_agree)) } },
        dismissButton = { TextButton(onClick = onCancel) { Text(stringResource(R.string.brd_cancel)) } },
    )
}

// ── Everyone ─────────────────────────────────────────────────────────────────

private data class PublicSpecies(val latin: String, val sightings: Int, val cells: Int, val photos: Int, val lastWindow: Long, val rare: Int = 0)

@Composable
private fun EveryoneList(onOpen: (String) -> Unit) {
    val ctx = LocalContext.current
    val list by produceState<List<PublicSpecies>?>(null) {
        value = withContext(Dispatchers.IO) {
            runCatching {
                val a = JSONArray(BirdsSync.getJson("/species"))
                (0 until a.length()).map { a.getJSONObject(it) }.map {
                    PublicSpecies(it.getString("latin"), it.getInt("sightings"), it.getInt("cells"),
                        it.optInt("photos"), it.getLong("last_window"), it.optInt("rare"))
                }
            }.getOrDefault(emptyList())
        }
    }
    when {
        list == null -> Text(stringResource(R.string.brd_loading), color = HoneTextFaint)
        list!!.isEmpty() -> Text(stringResource(R.string.brd_everyone_empty),
            style = MaterialTheme.typography.bodyMedium, color = HoneTextFaint)
        else -> LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            items(list!!.distinctBy { it.latin }, key = { it.latin }) { s ->
                Row(
                    Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface, RoundedCornerShape(16.dp))
                        .clickable { onOpen(s.latin) }.padding(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    SpeciesThumb(s.latin, 64)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Names(s.latin, Birds.english(ctx, s.latin))
                        Text(listOfNotNull(
                            pluralStringResource(R.plurals.brd_n_sightings, s.sightings, s.sightings),
                            pluralStringResource(R.plurals.brd_n_places, s.cells, s.cells),
                            pluralStringResource(R.plurals.brd_n_photos, s.photos, s.photos),
                            if (s.rare > 0) stringResource(R.string.brd_n_rare, s.rare) else null,
                            stringResource(R.string.brd_last, ago(s.lastWindow * 900_000L)),
                        ).joinToString(" · "),
                            style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
                    }
                }
            }
        }
    }
}

@Composable
private fun PublicDetail(latin: String, onBack: () -> Unit) {
    val ctx = LocalContext.current
    val img by produceState<SpeciesImage?>(null, latin) { value = withContext(Dispatchers.IO) { Birds.image(ctx, latin) } }
    val bmp = remember(img) { img?.let { Birds.bitmap(it.file, 1080) } }
    val data by produceState<JSONObject?>(null, latin) {
        value = withContext(Dispatchers.IO) { runCatching { JSONObject(BirdsSync.getJson("/species/" + Uri.encode(latin))) }.getOrNull() }
    }
    LazyColumn(Modifier.fillMaxSize().padding(horizontal = 20.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        item {
            Row(Modifier.padding(top = 16.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, stringResource(R.string.fw_back)) }
                Column { Names(latin, Birds.english(ctx, latin)) }
            }
        }
        item {
            if (bmp != null) {
                // Whole photo (no crop): box follows the photo's aspect, clamped so very tall
                // portraits stay on screen; Fit letterboxes anything outside the clamp.
                val ratio = (bmp.width.toFloat() / bmp.height.coerceAtLeast(1)).coerceIn(0.75f, 2.5f)
                Image(bmp.asImageBitmap(), null, contentScale = ContentScale.Fit,
                    modifier = Modifier.fillMaxWidth().aspectRatio(ratio).clip(RoundedCornerShape(16.dp))
                        .background(MaterialTheme.colorScheme.surfaceVariant))
                img?.let { Text(photoCredit(it),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextFaint) }
            }
        }
        item { CallPlayer(latin) }
        val photos = data?.optJSONArray("photos")
        if (photos != null && photos.length() > 0) {
            item { Text(stringResource(R.string.brd_community_photos), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold) }
            item {
                LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items((0 until photos.length()).map { photos.getJSONObject(it) }, key = { it.getString("id") }) { p ->
                        val b by produceState<android.graphics.Bitmap?>(null, p.getString("id")) {
                            value = withContext(Dispatchers.IO) {
                                runCatching { BirdsSync.cachedBytes(ctx, p.getString("url")).let { android.graphics.BitmapFactory.decodeByteArray(it, 0, it.size) } }.getOrNull()
                            }
                        }
                        Column {
                            b?.let { Image(it.asImageBitmap(), null, contentScale = ContentScale.Crop,
                                modifier = Modifier.size(140.dp).clip(RoundedCornerShape(10.dp))) }
                            Text(p.optString("account").ifEmpty { stringResource(R.string.brd_anonymous) }, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
                        }
                    }
                }
            }
        }
        val sightings = data?.optJSONArray("sightings")
        item { Text(stringResource(R.string.brd_sightings_count, sightings?.length() ?: 0), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold) }
        if (sightings != null) items((0 until minOf(sightings.length(), 100)).map { sightings.getJSONObject(it) }) { s ->
            Text(stringResource(R.string.brd_sighting_row,
                DateUtils.formatDateTime(ctx, s.getLong("window") * 900_000L, DateUtils.FORMAT_SHOW_DATE or DateUtils.FORMAT_SHOW_TIME),
                s.getInt("conf_q8") * 100 / 255, s.optString("account").ifEmpty { stringResource(R.string.brd_hidden_name) }, s.getInt("res")) +
                    when (s.optString("rare")) {
                        "unconfirmed" -> " · " + stringResource(R.string.brd_rare_unconfirmed)
                        "confirmed" -> " · " + stringResource(R.string.brd_rare_confirmed)
                        else -> ""
                    },
                style = MaterialTheme.typography.bodySmall, color = HoneTextDim)
        }
        item { Spacer(Modifier.height(24.dp)) }
    }
}

// ── Map ──────────────────────────────────────────────────────────────────────

@Composable
private fun BirdMap() {
    val ctx = LocalContext.current
    var scale by remember { mutableIntStateOf(0) }
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    val mapView = remember {
        org.maplibre.android.MapLibre.getInstance(ctx)
        org.maplibre.android.maps.MapView(ctx).apply { onCreate(null) }
    }
    DisposableEffect(lifecycle) {
        val obs = androidx.lifecycle.LifecycleEventObserver { _, e ->
            when (e) {
                androidx.lifecycle.Lifecycle.Event.ON_START -> mapView.onStart()
                androidx.lifecycle.Lifecycle.Event.ON_RESUME -> mapView.onResume()
                androidx.lifecycle.Lifecycle.Event.ON_PAUSE -> mapView.onPause()
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> mapView.onStop()
                else -> {}
            }
        }
        lifecycle.addObserver(obs); mapView.onStart(); mapView.onResume()
        onDispose { lifecycle.removeObserver(obs); mapView.onPause(); mapView.onStop(); mapView.onDestroy() }
    }
    var info by remember { mutableStateOf("") }
    LaunchedEffect(scale) {
        val res = intArrayOf(9, 5, 3)[scale]
        val fc = withContext(Dispatchers.IO) {
            runCatching {
                val a = JSONArray(BirdsSync.getJson("/map?res=$res"))
                val feats = JSONArray()
                for (i in 0 until a.length()) {
                    val c = a.getJSONObject(i)
                    val ring = network.hone.app.sightings.Cells.boundary(c.getString("cell")) ?: continue
                    val coords = JSONArray().apply {
                        ring.forEach { (lat, lng) -> put(JSONArray().put(lng).put(lat)) }
                        put(JSONArray().put(ring[0].second).put(ring[0].first))
                    }
                    feats.put(JSONObject().put("type", "Feature")
                        .put("properties", JSONObject().put("n", c.getInt("sightings")).put("species", c.getInt("species")))
                        .put("geometry", JSONObject().put("type", "Polygon").put("coordinates", JSONArray().put(coords))))
                }
                info = ctx.resources.getQuantityString(R.plurals.brd_map_areas, a.length(), a.length())
                JSONObject().put("type", "FeatureCollection").put("features", feats).toString()
            }.getOrElse { info = ctx.getString(R.string.brd_map_unavailable); """{"type":"FeatureCollection","features":[]}""" }
        }
        val fix = network.hone.app.sightings.SightingsEngine.lastFix()
        mapView.getMapAsync { map ->
            map.setStyle(org.maplibre.android.maps.Style.Builder().fromUri(MAP_STYLE)) { style ->
                style.getSourceAs<org.maplibre.android.style.sources.GeoJsonSource>("birds")?.setGeoJson(fc) ?: run {
                    style.addSource(org.maplibre.android.style.sources.GeoJsonSource("birds", fc))
                    style.addLayer(org.maplibre.android.style.layers.FillLayer("birds-fill", "birds").withProperties(
                        org.maplibre.android.style.layers.PropertyFactory.fillColor("#B8F06A"),
                        org.maplibre.android.style.layers.PropertyFactory.fillOpacity(0.45f),
                        org.maplibre.android.style.layers.PropertyFactory.fillOutlineColor("#B8F06A"),
                    ))
                }
                val zoom = doubleArrayOf(12.0, 7.0, 1.2)[scale]
                val target = if (fix != null && scale < 2) org.maplibre.android.geometry.LatLng(fix.latitude, fix.longitude)
                    else org.maplibre.android.geometry.LatLng(13.7, -89.2)
                map.moveCamera(org.maplibre.android.camera.CameraUpdateFactory.newLatLngZoom(target, zoom))
            }
        }
    }
    Column(Modifier.fillMaxSize()) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf(stringResource(R.string.brd_scale_local), stringResource(R.string.brd_scale_regional),
                stringResource(R.string.brd_scale_world)).forEachIndexed { i, t ->
                FilterChip(selected = scale == i, onClick = { scale = i }, label = { network.hone.app.ui.FitText(t) })
            }
        }
        Text(info, style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        Spacer(Modifier.height(6.dp))
        androidx.compose.ui.viewinterop.AndroidView({ mapView },
            Modifier.fillMaxWidth().weight(1f).clip(RoundedCornerShape(16.dp)))
        Text(stringResource(R.string.brd_map_credit), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
    }
}

private const val MAP_STYLE = "https://tiles.openfreemap.org/styles/dark"

private fun ago(t: Long): String =
    DateUtils.getRelativeTimeSpanString(t, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS).toString()

// ── Where I heard this bird (local log only, never sent) ───────────────────────

@Composable
private fun WhereHeard(s: MySpecies) {
    val ctx = LocalContext.current
    val hp by produceState<network.hone.app.birds.HeardPlaces?>(null, s.latin, s.count) {
        value = withContext(Dispatchers.IO) { network.hone.app.birds.Places.forSpecies(ctx, s.history) }
    }
    val r = hp ?: return
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(pluralStringResource(R.plurals.brd_heard_in_places, r.places.size, r.places.size),
            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        if (r.places.isNotEmpty()) PlacesMap(r.places)
        r.places.forEach { p ->
            Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface, RoundedCornerShape(12.dp)).padding(12.dp)) {
                Text(p.label, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
                Text(stringResource(R.string.brd_place_row, p.count, ago(p.first), ago(p.last), confidenceWord(p.bestConf, s.rare)),
                    style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
            }
        }
        if (r.unlocated > 0) Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surface, RoundedCornerShape(12.dp)).padding(12.dp)) {
            Text(stringResource(R.string.brd_place_not_recorded), style = MaterialTheme.typography.bodyMedium, color = HoneTextDim)
            Text(stringResource(R.string.brd_heard_no_fix, r.unlocated), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        }
        Text(stringResource(R.string.brd_places_note),
            style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
    }
}

@Composable
private fun PlacesMap(places: List<network.hone.app.birds.HeardPlace>) {
    val ctx = LocalContext.current
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    val mapView = remember {
        org.maplibre.android.MapLibre.getInstance(ctx)
        org.maplibre.android.maps.MapView(ctx).apply { onCreate(null) }
    }
    DisposableEffect(lifecycle) {
        val obs = androidx.lifecycle.LifecycleEventObserver { _, e ->
            when (e) {
                androidx.lifecycle.Lifecycle.Event.ON_START -> mapView.onStart()
                androidx.lifecycle.Lifecycle.Event.ON_RESUME -> mapView.onResume()
                androidx.lifecycle.Lifecycle.Event.ON_PAUSE -> mapView.onPause()
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> mapView.onStop()
                else -> {}
            }
        }
        lifecycle.addObserver(obs); mapView.onStart(); mapView.onResume()
        onDispose { lifecycle.removeObserver(obs); mapView.onPause(); mapView.onStop(); mapView.onDestroy() }
    }
    LaunchedEffect(places) {
        val feats = JSONArray()
        val pins = JSONArray()
        places.forEach { p ->
            p.cells.forEach { c -> val ring = network.hone.app.sightings.Cells.boundary(c)
            if (ring != null) {
                val coords = JSONArray().apply {
                    ring.forEach { (lat, lng) -> put(JSONArray().put(lng).put(lat)) }
                    put(JSONArray().put(ring[0].second).put(ring[0].first))
                }
                feats.put(JSONObject().put("type", "Feature").put("properties", JSONObject().put("n", p.count))
                    .put("geometry", JSONObject().put("type", "Polygon").put("coordinates", JSONArray().put(coords))))
            } }
            pins.put(JSONObject().put("type", "Feature").put("properties", JSONObject().put("n", p.count))
                .put("geometry", JSONObject().put("type", "Point").put("coordinates", JSONArray().put(p.lon).put(p.lat))))
        }
        val hexes = JSONObject().put("type", "FeatureCollection").put("features", feats).toString()
        val points = JSONObject().put("type", "FeatureCollection").put("features", pins).toString()
        mapView.getMapAsync { map ->
            map.uiSettings.setAllGesturesEnabled(false)
            map.uiSettings.isAttributionEnabled = false
            map.uiSettings.isLogoEnabled = false
            map.setStyle(org.maplibre.android.maps.Style.Builder().fromUri(MAP_STYLE)) { style ->
                style.addSource(org.maplibre.android.style.sources.GeoJsonSource("heard-hex", hexes))
                style.addSource(org.maplibre.android.style.sources.GeoJsonSource("heard-pin", points))
                style.addLayer(org.maplibre.android.style.layers.FillLayer("heard-fill", "heard-hex").withProperties(
                    org.maplibre.android.style.layers.PropertyFactory.fillColor("#B8F06A"),
                    org.maplibre.android.style.layers.PropertyFactory.fillOpacity(0.40f),
                    org.maplibre.android.style.layers.PropertyFactory.fillOutlineColor("#B8F06A"),
                ))
                style.addLayer(org.maplibre.android.style.layers.CircleLayer("heard-dot", "heard-pin").withProperties(
                    org.maplibre.android.style.layers.PropertyFactory.circleColor("#B8F06A"),
                    org.maplibre.android.style.layers.PropertyFactory.circleRadius(5f),
                    org.maplibre.android.style.layers.PropertyFactory.circleStrokeColor("#FFFFFF"),
                    org.maplibre.android.style.layers.PropertyFactory.circleStrokeWidth(1.5f),
                ))
                val cam = if (places.size == 1) org.maplibre.android.camera.CameraUpdateFactory.newLatLngZoom(
                    org.maplibre.android.geometry.LatLng(places[0].lat, places[0].lon), 14.0)
                else org.maplibre.android.camera.CameraUpdateFactory.newLatLngBounds(
                    org.maplibre.android.geometry.LatLngBounds.Builder().apply {
                        places.forEach { include(org.maplibre.android.geometry.LatLng(it.lat, it.lon)) }
                    }.build(), 60)
                runCatching { map.moveCamera(cam) }.onFailure {
                    map.moveCamera(org.maplibre.android.camera.CameraUpdateFactory.newLatLngZoom(
                        org.maplibre.android.geometry.LatLng(places[0].lat, places[0].lon), 12.0))
                }
                if (map.cameraPosition.zoom > 15.0) map.moveCamera(org.maplibre.android.camera.CameraUpdateFactory.zoomTo(15.0))
            }
        }
    }
    androidx.compose.ui.viewinterop.AndroidView({ mapView },
        Modifier.fillMaxWidth().height(180.dp).clip(RoundedCornerShape(14.dp)))
    Text(stringResource(R.string.brd_map_credit), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
}


@Composable
private fun RarityLine(card: Collection.Card) {
    if (card.pips == 0 && card.shiny == null) return
    val word = when (card.pips) {
        1 -> androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_rarity_common)
        2 -> androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_rarity_uncommon)
        3 -> androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_rarity_rare)
        else -> ""
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        if (card.pips > 0) {
            Text("●".repeat(card.pips) + "○".repeat(3 - card.pips), style = MaterialTheme.typography.labelMedium,
                color = if (card.pips == 3) OrnGold else OrnChorus)
            Text(word, style = MaterialTheme.typography.labelSmall, color = HoneTextDim)
        }
        if (card.shiny != null) Text("✦ " + androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_rarity_shiny),
            style = MaterialTheme.typography.labelMedium, color = OrnGold)
    }
}

/** Twelve weeks, oldest left: bar height = times heard that week. */
@Composable
private fun WeekStrip(s: MySpecies) {
    val w = remember(s.latin, s.count) { Collection.weeks(s.history) }
    val top = (w.maxOrNull() ?: 0).coerceAtLeast(1)
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(Modifier.fillMaxWidth().height(44.dp), horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.Bottom) {
            w.forEach { n ->
                Box(Modifier.weight(1f).fillMaxHeight(if (n == 0) 0.08f else 0.25f + 0.75f * n / top)
                    .background(if (n == 0) OrnTwig else OrnChorus, RoundedCornerShape(3.dp)))
            }
        }
        Row(Modifier.fillMaxWidth()) {
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_weeks_ago), style = MaterialTheme.typography.labelSmall,
                color = HoneTextFaint, modifier = Modifier.weight(1f))
            Text(androidx.compose.ui.res.stringResource(network.hone.app.R.string.orn_this_week), style = MaterialTheme.typography.labelSmall, color = HoneTextFaint)
        }
    }
}

@Composable
private fun photoCredit(img: SpeciesImage): String =
    if (img.pageUrl.contains("wikimedia")) stringResource(R.string.brd_photo_credit_commons, img.credit, img.license)
    else stringResource(R.string.brd_photo_credit, img.credit, img.license)

/** Local photo upload state (machine word in the photo's json) as words for people. */
@Composable
private fun photoStatus(st: String): String = when (st) {
    "queued" -> stringResource(R.string.brd_photo_queued)
    "published" -> stringResource(R.string.brd_photo_published)
    "refused" -> stringResource(R.string.brd_photo_refused)
    else -> st
}

/** Indexer status words (hone_occupancy.py STATUS_WORDS) as translated text; unknown words pass through. */
@Composable
fun statusWord(st: String): String = when (st) {
    "Regular here" -> stringResource(R.string.orn_regular_here)
    "Heard recently" -> stringResource(R.string.orn_heard_recently)
    "Possible" -> stringResource(R.string.orn_possible)
    "Fading" -> stringResource(R.string.orn_fading)
    "Gone for the season" -> stringResource(R.string.orn_gone)
    "No longer heard" -> stringResource(R.string.brd_status_no_longer_heard)
    else -> st
}
