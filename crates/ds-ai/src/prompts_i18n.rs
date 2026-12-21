//! Localized built-in prompt catalog metadata across all 21 supported UI locales.

use ds_core::i18n::Locale;

/// Returns the localized `(name, description)` for a built-in prompt ID, or `None` for custom IDs.
#[must_use]
pub fn localized_prompt_meta(prompt_id: &str, locale: Locale) -> Option<(&'static str, &'static str)> {
    match prompt_id {
        "rewrite_polish" => Some(meta_rewrite_polish(locale)),
        "expand" => Some(meta_expand(locale)),
        "shorten" => Some(meta_shorten(locale)),
        "translate_en" => Some(meta_translate_en(locale)),
        "translate_zh" => Some(meta_translate_zh(locale)),
        "fix_grammar" => Some(meta_fix_grammar(locale)),
        "structure_table" => Some(meta_structure_table(locale)),
        "structure_checklist" => Some(meta_structure_checklist(locale)),
        "meeting_minutes" => Some(meta_meeting_minutes(locale)),
        "synthesize_brief" => Some(meta_synthesize_brief(locale)),
        _ => None,
    }
}

const fn meta_rewrite_polish(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Polish & Clarify", "Improve clarity, flow, and tone while preserving meaning and Markdown formatting"),
        Locale::ZhCn => ("润色与精炼", "优化表达清晰度、行文流畅度与语气，同时保留原意与 Markdown 格式"),
        Locale::ZhTw => ("潤飾與精煉", "優化表達清晰度、行文流暢度與語氣，同時保留原意與 Markdown 格式"),
        Locale::Ja => ("推敲・ブラッシュアップ", "意味と Markdown 形式を保ったまま、明確さ・流れ・トーンを整えます"),
        Locale::Ko => ("다듬기 및 명확화", "원래 의미와 Markdown 서식을 유지하면서 문장의 명확성과 흐름을 개선합니다"),
        Locale::De => ("Überarbeiten & Klären", "Verständlichkeit, Lesefluss und Ton verbessern und Markdown-Formatierung bewahren"),
        Locale::Fr => ("Peaufiner et clarifier", "Améliorer la clarté, la fluidité et le ton tout en préservant le sens et le Markdown"),
        Locale::Es => ("Pulir y aclarar", "Mejorar claridad, fluidez y tono conservando el sentido y el formato Markdown"),
        Locale::It => ("Rifinisci e chiarisci", "Migliora chiarezza, scorrevolezza e tono preservando significato e formattazione Markdown"),
        Locale::Nl => ("Polijsten en verduidelijken", "Verbeter helderheid, stijl en toon met behoud van betekenis en Markdown-opmaak"),
        Locale::PtBr => ("Polir e esclarecer", "Melhorar clareza, fluidez e tom preservando o sentido e a formatação Markdown"),
        Locale::PtPt => ("Polir e clarificar", "Melhorar a clareza, fluidez e tom preservando o significado e o formato Markdown"),
        Locale::Ru => ("Улучшить и прояснить", "Повысить ясность, плавность и тон текста с сохранением смысла и разметки Markdown"),
        Locale::Pl => ("Dopracuj i wyjaśnij", "Popraw przejrzystość, płynność i ton, zachowując znaczenie oraz formatowanie Markdown"),
        Locale::Cs => ("Vylepšit a zpřesnit", "Zlepšit srozumitelnost, plynulost a tón při zachování významu a formátu Markdown"),
        Locale::Da => ("Polér og tydeliggør", "Forbedr klarhed, flow og tone med bevarelse af betydning og Markdown-formatering"),
        Locale::Hu => ("Finomítás és pontosítás", "Érthetőség, gördülékenység és hangnem javítása a jelentés és a Markdown megőrzésével"),
        Locale::No => ("Finpuss og tydeliggjør", "Forbedre klarhet, flyt og tone samtidig som mening og Markdown-formatering bevares"),
        Locale::Sv => ("Putsa och förtydliga", "Förbättra tydlighet, flyt och ton samtidigt som betydelse och Markdown-format bevaras"),
        Locale::Th => ("ขัดเกลาและทำให้ชัดเจน", "ปรับปรุงความชัดเจน ความลื่นไหล และน้ำเสียงโดยคงความหมายและรูปแบบ Markdown"),
        Locale::Tr => ("Parlat ve Netleştir", "Anlamı ve Markdown biçimini koruyarak netliği, akıcılığı ve üslubu iyileştir"),
    }
}

const fn meta_expand(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Expand Details", "Elaborate on brief points with concrete structure and helpful transitions"),
        Locale::ZhCn => ("扩充细节", "为简略要点补充具体结构、说明与自然过渡"),
        Locale::ZhTw => ("擴充細節", "為簡略要點補充具體結構、說明與自然過渡"),
        Locale::Ja => ("詳細を展開", "簡潔な箇条書きに具体的な構成と自然なつながりを補います"),
        Locale::Ko => ("세부 내용 확장", "간략한 요점에 구체적인 구조와 자연스러운 연결 설명을 보강합니다"),
        Locale::De => ("Details erweitern", "Knappe Punkte mit klarer Struktur und hilfreichen Übergängen ausführen"),
        Locale::Fr => ("Développer les détails", "Étoffer des points brefs avec une structure claire et des transitions utiles"),
        Locale::Es => ("Ampliar detalles", "Desarrollar puntos breves con estructura concreta y transiciones claras"),
        Locale::It => ("Espandi dettagli", "Arricchisci i punti brevi con struttura concreta e collegamenti efficaci"),
        Locale::Nl => ("Details uitbreiden", "Werk korte punten uit met concrete structuur en duidelijke overgangen"),
        Locale::PtBr => ("Expandir detalhes", "Detalhar pontos breves com estrutura concreta e transições úteis"),
        Locale::PtPt => ("Expandir detalhes", "Desenvolver pontos breves com estrutura concreta e transições claras"),
        Locale::Ru => ("Раскрыть подробнее", "Развернуть краткие тезисы, добавив структуру и плавные переходы"),
        Locale::Pl => ("Rozwiń szczegóły", "Rozbuduj krótkie punkty o konkretną strukturę i czytelne przejścia"),
        Locale::Cs => ("Rozvést podrobnosti", "Rozpracovat stručné body pomocí konkrétní struktury a plynulých přechodů"),
        Locale::Da => ("Uddyb detaljer", "Udfold korte punkter med konkret struktur og gode overgange"),
        Locale::Hu => ("Részletek kifejtése", "Rövid pontok kibontása konkrét szerkezettel és világos átmenetekkel"),
        Locale::No => ("Utdyp detaljer", "Utdyp korte punkter med konkret struktur og tydelige overganger"),
        Locale::Sv => ("Utveckla detaljer", "Utför korta punkter med konkret struktur och tydliga övergångar"),
        Locale::Th => ("ขยายรายละเอียด", "ขยายความประเด็นสั้น ๆ ด้วยโครงสร้างที่ชัดเจนและความเชื่อมโยงที่เหมาะสม"),
        Locale::Tr => ("Ayrıntıları Genişlet", "Kısa maddeleri somut yapı ve akıcı geçişlerle detaylandır"),
    }
}

const fn meta_shorten(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Shorten & Tighten", "Condense into crisp, high-signal wording without losing key facts"),
        Locale::ZhCn => ("精简压缩", "提炼成凝练、高信息密度的表述，不丢失关键事实"),
        Locale::ZhTw => ("精簡壓縮", "提煉成凝練、高資訊密度的表述，不遺失關鍵事實"),
        Locale::Ja => ("要約・簡潔化", "重要な事実を残したまま、密度の高い簡潔な文章に圧縮します"),
        Locale::Ko => ("요약 및 압축", "핵심 사실을 놓치지 않으면서 간결하고 밀도 높은 문장으로 줄입니다"),
        Locale::De => ("Kürzen & Straffen", "Ohne Verlust wichtiger Fakten auf prägnante Kernaussagen verdichten"),
        Locale::Fr => ("Raccourcir et condenser", "Condenser en formulations percutantes sans perdre les faits essentiels"),
        Locale::Es => ("Acortar y sintetizar", "Condensar en frases precisas y directas sin perder datos clave"),
        Locale::It => ("Accorcia e condensa", "Sintetizza in frasi incisive e ad alta densità informativa senza perdere fatti chiave"),
        Locale::Nl => ("Inkorten en aanscherpen", "Vat samen tot kernachtige bewoordingen zonder belangrijke feiten te verliezen"),
        Locale::PtBr => ("Encurtar e enxugar", "Condensar em texto direto e de alto sinal sem perder fatos essenciais"),
        Locale::PtPt => ("Encurtar e condensar", "Condensar em redação concisa e direta sem perder factos essenciais"),
        Locale::Ru => ("Сократить и сжать", "Сжать до ёмких и точных формулировок без потери ключевых фактов"),
        Locale::Pl => ("Skróć i zagęść", "Skondensuj do zwięzłej formy o wysokiej wartości bez utraty kluczowych faktów"),
        Locale::Cs => ("Zkrátit a zhustit", "Zhustit do úderného textu bez ztráty klíčových faktů"),
        Locale::Da => ("Forkort og stram op", "Kondensér til præcis og indholdsrig tekst uden at miste vigtige fakta"),
        Locale::Hu => ("Rövidítés és tömörítés", "Tömör, lényegre törő megfogalmazás a kulcstények megőrzésével"),
        Locale::No => ("Forkort og stram inn", "Kondenser til konsis tekst med høy informasjonsverdi uten å miste viktige fakta"),
        Locale::Sv => ("Korta ner och strama åt", "Kondensera till koncis text med högt informationsvärde utan att tappa fakta"),
        Locale::Th => ("ย่อให้กระชับ", "ย่อเนื้อหาให้กระชับและตรงประเด็นโดยไม่สูญเสียข้อเท็จจริงสำคัญ"),
        Locale::Tr => ("Kısalt ve Sıkılaştır", "Temel bilgileri kaybetmeden net ve öz ifadelerle yoğunlaştır"),
    }
}

const fn meta_translate_en(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Translate to English", "Translate cleanly into natural English while keeping Markdown intact"),
        Locale::ZhCn => ("翻译为英文", "流畅地翻译为地道英文，同时完整保留 Markdown 排版"),
        Locale::ZhTw => ("翻譯為英文", "流暢地翻譯為道地英文，同時完整保留 Markdown 排版"),
        Locale::Ja => ("英語に翻訳", "Markdown を保持したまま自然な英語に翻訳します"),
        Locale::Ko => ("영어로 번역", "Markdown 서식을 유지한 채 자연스러운 영어로 번역합니다"),
        Locale::De => ("Ins Englische übersetzen", "Sauber in natürliches Englisch übersetzen und Markdown beibehalten"),
        Locale::Fr => ("Traduire en anglais", "Traduire proprement en anglais naturel tout en préservant le Markdown"),
        Locale::Es => ("Traducir al inglés", "Traducir con naturalidad al inglés manteniendo el formato Markdown"),
        Locale::It => ("Traduci in inglese", "Traduci in inglese naturale mantenendo intatto il formato Markdown"),
        Locale::Nl => ("Vertalen naar Engels", "Vertaal vloeiend naar natuurlijk Engels met behoud van Markdown"),
        Locale::PtBr => ("Traduzir para inglês", "Traduzir com naturalidade para inglês mantendo o Markdown intacto"),
        Locale::PtPt => ("Traduzir para inglês", "Traduzir com naturalidade para inglês mantendo o Markdown intacto"),
        Locale::Ru => ("Перевести на английский", "Аккуратно перевести на естественный английский с сохранением Markdown"),
        Locale::Pl => ("Przetłumacz na angielski", "Przetłumacz płynnie na naturalny angielski z zachowaniem Markdown"),
        Locale::Cs => ("Přeložit do angličtiny", "Přeložit plynule do přirozené angličtiny se zachováním Markdown"),
        Locale::Da => ("Oversæt til engelsk", "Oversæt klart til naturligt engelsk med bevarelse af Markdown"),
        Locale::Hu => ("Fordítás angolra", "Fordítás természetes angol nyelvre a Markdown formázás megőrzésével"),
        Locale::No => ("Oversett til engelsk", "Oversett rent til naturlig engelsk samtidig som Markdown bevares"),
        Locale::Sv => ("Översätt till engelska", "Översätt smidigt till naturlig engelska med bevarad Markdown"),
        Locale::Th => ("แปลเป็นภาษาอังกฤษ", "แปลเป็นภาษาอังกฤษที่เป็นธรรมชาติโดยคงรูปแบบ Markdown ไว้ครบถ้วน"),
        Locale::Tr => ("İngilizceye Çevir", "Markdown biçimini koruyarak doğal İngilizceye akıcı şekilde çevir"),
    }
}

const fn meta_translate_zh(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Translate to Chinese", "Translate cleanly into Simplified Chinese while keeping Markdown intact"),
        Locale::ZhCn => ("翻译为简体中文", "流畅地翻译为地道简体中文，同时完整保留 Markdown 排版"),
        Locale::ZhTw => ("翻譯為簡體中文", "流暢地翻譯為道地簡體中文，同時完整保留 Markdown 排版"),
        Locale::Ja => ("中国語（簡体字）に翻訳", "Markdown を保持したまま自然な簡体字中国語に翻訳します"),
        Locale::Ko => ("중국어(간체)로 번역", "Markdown 서식을 유지한 채 자연스러운 중국어 간체로 번역합니다"),
        Locale::De => ("Ins Chinesische übersetzen", "Sauber ins vereinfachte Chinesisch übersetzen und Markdown beibehalten"),
        Locale::Fr => ("Traduire en chinois", "Traduire proprement en chinois simplifié tout en préservant le Markdown"),
        Locale::Es => ("Traducir al chino", "Traducir con naturalidad al chino simplificado manteniendo el formato Markdown"),
        Locale::It => ("Traduci in cinese", "Traduci in cinese semplificato naturale mantenendo il formato Markdown"),
        Locale::Nl => ("Vertalen naar Chinees", "Vertaal vloeiend naar vereenvoudigd Chinees met behoud van Markdown"),
        Locale::PtBr => ("Traduzir para chinês", "Traduzir com naturalidade para chinês simplificado mantendo o Markdown"),
        Locale::PtPt => ("Traduzir para chinês", "Traduzir com naturalidade para chinês simplificado mantendo o Markdown"),
        Locale::Ru => ("Перевести на китайский", "Перевести на естественный упрощённый китайский с сохранением Markdown"),
        Locale::Pl => ("Przetłumacz na chiński", "Przetłumacz płynnie na chiński uproszczony z zachowaniem Markdown"),
        Locale::Cs => ("Přeložit do čínštiny", "Přeložit do přirozené zjednodušené čínštiny se zachováním Markdown"),
        Locale::Da => ("Oversæt til kinesisk", "Oversæt klart til forenklet kinesisk med bevarelse af Markdown"),
        Locale::Hu => ("Fordítás kínaira", "Fordítás természetes egyszerűsített kínaira a Markdown megőrzésével"),
        Locale::No => ("Oversett til kinesisk", "Oversett rent til forenklet kinesisk samtidig som Markdown bevares"),
        Locale::Sv => ("Översätt till kinesiska", "Översätt smidigt till förenklad kinesiska med bevarad Markdown"),
        Locale::Th => ("แปลเป็นภาษาจีน", "แปลเป็นภาษาจีนตัวย่อที่เป็นธรรมชาติโดยคงรูปแบบ Markdown"),
        Locale::Tr => ("Çinceye Çevir", "Markdown biçimini koruyarak doğal Basitleştirilmiş Çinceye çevir"),
    }
}

const fn meta_fix_grammar(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Fix Spelling & Grammar", "Correct typos, punctuation, and grammar minimally without changing voice"),
        Locale::ZhCn => ("纠错与校对", "最小化修正错别字、标点符号与语法问题，保留原有表达风格"),
        Locale::ZhTw => ("糾錯與校對", "最小化修正錯別字、標點符號與語法問題，保留原有表達風格"),
        Locale::Ja => ("誤字・文法を修正", "文体を変えずに誤字・句読点・文法ミスのみを最小限で修正します"),
        Locale::Ko => ("맞춤법 및 문법 교정", "문체를 바꾸지 않고 오탈자, 문장 부호, 문법만 최소한으로 교정합니다"),
        Locale::De => ("Rechtschreibung & Grammatik korrigieren", "Tippfehler, Zeichensetzung und Grammatik behutsam korrigieren ohne den Stil zu ändern"),
        Locale::Fr => ("Corriger orthographe et grammaire", "Corriger fautes, ponctuation et grammaire avec retenue sans altérer le style"),
        Locale::Es => ("Corregir ortografía y gramática", "Corregir erratas, puntuación y gramática mínimamente sin alterar el estilo"),
        Locale::It => ("Correggi ortografia e grammatica", "Correggi refusi, punteggiatura e grammatica con interventi minimi rispettando lo stile"),
        Locale::Nl => ("Spelling en grammatica verbeteren", "Corrigeer typefouten, interpunctie en grammatica subtiel zonder stijlverandering"),
        Locale::PtBr => ("Corrigir ortografia e gramática", "Corrigir erros de digitação, pontuação e gramática sem mudar o estilo"),
        Locale::PtPt => ("Corrigir ortografia e gramática", "Corrigir gralhas, pontuação e gramática de forma mínima sem alterar o tom"),
        Locale::Ru => ("Исправить орфографию и пунктуацию", "Точечно исправить опечатки, пунктуацию и грамматику, сохранив авторский стиль"),
        Locale::Pl => ("Popraw pisownię i gramatykę", "Popraw literówki, interpunkcję i gramatykę bez zmiany stylu wypowiedzi"),
        Locale::Cs => ("Opravit pravopis a gramatiku", "Šetrně opravit překlepy, interpunkci a gramatiku beze změny stylu"),
        Locale::Da => ("Ret stavning og grammatik", "Ret tastefejl, tegnsætning og grammatik skånsomt uden at ændre tonen"),
        Locale::Hu => ("Helyesírás és nyelvtan javítása", "Elütések, központozás és nyelvtan minimális javítása a stílus megőrzésével"),
        Locale::No => ("Rett staving og grammatikk", "Korriger skrivefeil, tegnsetting og grammatikk skånsomt uten å endre stilen"),
        Locale::Sv => ("Rätta stavning och grammatik", "Korrigera stavfel, interpunktion och grammatik varsamt utan att ändra tonen"),
        Locale::Th => ("แก้ไขตัวสะกดและไวยากรณ์", "แก้ไขคำผิด เครื่องหมายวรรคตอน และไวยากรณ์อย่างเหมาะสมโดยคงน้ำเสียงเดิม"),
        Locale::Tr => ("Yazım ve Dilbilgisini Düzelt", "Üslubu değiştirmeden yazım, noktalama ve dilbilgisi hatalarını asgari düzeyde düzelt"),
    }
}

const fn meta_structure_table(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Convert to Markdown Table", "Organize facts or comparisons in the selection into a Markdown table"),
        Locale::ZhCn => ("整理为 Markdown 表格", "将选中内容中的事实或对比信息整理为清晰的 Markdown 表格"),
        Locale::ZhTw => ("整理為 Markdown 表格", "將選取內容中的事實或比較資訊整理為清晰的 Markdown 表格"),
        Locale::Ja => ("Markdown テーブルに変換", "選択テキスト内の情報や比較をわかりやすい Markdown 表に整理します"),
        Locale::Ko => ("Markdown 표로 변환", "선택한 텍스트의 사실이나 비교 항목을 깔끔한 Markdown 표로 정리합니다"),
        Locale::De => ("In Markdown-Tabelle umwandeln", "Fakten oder Vergleiche der Auswahl in einer sauberen Markdown-Tabelle ordnen"),
        Locale::Fr => ("Convertir en tableau Markdown", "Organiser les faits ou comparaisons sélectionnés dans un tableau Markdown"),
        Locale::Es => ("Convertir en tabla Markdown", "Organizar datos o comparaciones de la selección en una tabla Markdown"),
        Locale::It => ("Converti in tabella Markdown", "Organizza dati o confronti della selezione in una tabella Markdown chiara"),
        Locale::Nl => ("Omzetten naar Markdown-tabel", "Orden feiten of vergelijkingen in de selectie tot een Markdown-tabel"),
        Locale::PtBr => ("Converter em tabela Markdown", "Organizar fatos ou comparações selecionadas em uma tabela Markdown"),
        Locale::PtPt => ("Converter em tabela Markdown", "Organizar factos ou comparações selecionadas numa tabela Markdown"),
        Locale::Ru => ("Преобразовать в таблицу Markdown", "Структурировать факты или сравнения из выделения в таблицу Markdown"),
        Locale::Pl => ("Konwertuj na tabelę Markdown", "Uporządkuj fakty lub porównania z zaznaczenia w czytelną tabelę Markdown"),
        Locale::Cs => ("Převést na tabulku Markdown", "Uspořádat fakta nebo srovnání ve výběru do přehledné tabulky Markdown"),
        Locale::Da => ("Konvertér til Markdown-tabel", "Organisér fakta eller sammenligninger i markeringen i en Markdown-tabel"),
        Locale::Hu => ("Alakítás Markdown táblázattá", "A kijelölt adatok vagy összehasonlítások rendezése Markdown táblázatba"),
        Locale::No => ("Konverter til Markdown-tabell", "Organiser fakta eller sammenligninger i utvalget til en ryddig Markdown-tabell"),
        Locale::Sv => ("Konvertera till Markdown-tabell", "Organisera fakta eller jämförelser i markeringen till en tydlig Markdown-tabell"),
        Locale::Th => ("แปลงเป็นตาราง Markdown", "จัดระเบียบข้อมูลหรือการเปรียบเทียบที่เลือกให้เป็นตาราง Markdown"),
        Locale::Tr => ("Markdown Tablosuna Dönüştür", "Seçimdeki verileri veya karşılaştırmaları düzenli bir Markdown tablosuna dönüştür"),
    }
}

const fn meta_structure_checklist(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Turn into Action Checklist", "Reframe scattered prose into an actionable Markdown task checklist"),
        Locale::ZhCn => ("转为行动清单", "将零散叙述提炼为可执行的 Markdown 待办勾选清单"),
        Locale::ZhTw => ("轉為行動清單", "將零散敘述提煉為可執行的 Markdown 待辦勾選清單"),
        Locale::Ja => ("アクションチェックリスト化", "散らばった文章を実行可能な Markdown タスクチェックリストに変換します"),
        Locale::Ko => ("실행 체크리스트로 변환", "흩어진 문장을 실행 가능한 Markdown 할 일 체크리스트로 재구성합니다"),
        Locale::De => ("In Aufgaben-Checkliste umwandeln", "Verstreute Notizen in eine umsetzbare Markdown-Checkliste umstrukturieren"),
        Locale::Fr => ("Transformer en liste d'actions", "Convertir un texte épars en liste de tâches Markdown actionnable"),
        Locale::Es => ("Convertir en lista de tareas", "Reorganizar texto disperso en una lista de tareas Markdown accionable"),
        Locale::It => ("Trasforma in checklist operativa", "Riorganizza il testo sparso in una checklist Markdown di azioni concrete"),
        Locale::Nl => ("Omzetten naar actielijst", "Zet losse tekst om in een uitvoerbare Markdown-takenlijst"),
        Locale::PtBr => ("Transformar em checklist de ações", "Reorganizar texto solto em uma lista de tarefas Markdown acionável"),
        Locale::PtPt => ("Transformar em lista de ações", "Reorganizar texto disperso numa checklist de tarefas Markdown acionável"),
        Locale::Ru => ("Превратить в чек-лист задач", "Преобразовать разрозненный текст в практичный чек-лист Markdown"),
        Locale::Pl => ("Zamień w listę zadań", "Przekształć rozproszony tekst w konkretną listę kontrolną Markdown"),
        Locale::Cs => ("Převést na seznam úkolů", "Přeformulovat nesouvislý text do praktického kontrolního seznamu Markdown"),
        Locale::Da => ("Lav til handlings-tjekliste", "Omdan spredt tekst til en handlingsorienteret Markdown-tjekliste"),
        Locale::Hu => ("Teendőlistává alakítás", "Szétszórt szöveg átalakítása végrehajtható Markdown ellenőrzőlistává"),
        Locale::No => ("Gjør om til handlings-sjekkliste", "Strukturer spredt tekst om til en konkret sjekkliste i Markdown"),
        Locale::Sv => ("Gör om till åtgärdslista", "Omvandla spridd text till en konkret åtgärdschecklista i Markdown"),
        Locale::Th => ("แปลงเป็นรายการตรวจสอบ", "จัดระเบียบข้อความให้เป็นรายการงาน Markdown ที่ลงมือทำได้ทันที"),
        Locale::Tr => ("Eylem Listesine Dönüştür", "Dağınık metni uygulanabilir bir Markdown görev listesine dönüştür"),
    }
}

const fn meta_meeting_minutes(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Structure Meeting Minutes", "Format raw meeting jottings into Agenda, Decisions, Action Items, and Open Questions"),
        Locale::ZhCn => ("整理会议纪要", "将零散会议记录整理为议程、决议、行动项与待确认问题"),
        Locale::ZhTw => ("整理會議紀錄", "將零散會議筆記整理為議程、決議、行動項目與待確認問題"),
        Locale::Ja => ("議事録を構造化", "メモ書きを「議題・決定事項・アクションアイテム・未決事項」に整理します"),
        Locale::Ko => ("회의록 구조화", "메모를 안건, 결정 사항, 실행 과제, 미결 질문 형식으로 정리합니다"),
        Locale::De => ("Besprechungsnotizen strukturieren", "Rohnotizen in Agenda, Beschlüsse, Aufgaben und offene Fragen gliedern"),
        Locale::Fr => ("Structurer le compte rendu", "Mettre en forme les notes en Ordre du jour, Décisions, Actions et Questions ouvertes"),
        Locale::Es => ("Estructurar acta de reunión", "Organizar apuntes en Agenda, Decisiones, Acciones y Dudas abiertas"),
        Locale::It => ("Struttura verbale riunione", "Organizza appunti in Ordine del giorno, Decisioni, Azioni e Questioni aperte"),
        Locale::Nl => ("Notulen structureren", "Vorm ruwe notities om in Agenda, Besluiten, Actiepunten en Open vragen"),
        Locale::PtBr => ("Estruturar ata de reunião", "Organizar anotações em Pauta, Decisões, Ações e Questões em aberto"),
        Locale::PtPt => ("Estruturar ata de reunião", "Formatar notas em Agenda, Decisões, Ações e Questões em aberto"),
        Locale::Ru => ("Структурировать протокол встречи", "Оформить заметки по разделам: повестка, решения, задачи и открытые вопросы"),
        Locale::Pl => ("Uporządkuj notatki ze spotkania", "Sformatuj notatki w Agendę, Decyzje, Zadania i Otwarte pytania"),
        Locale::Cs => ("Strukturovat zápis ze schůzky", "Uspořádat poznámky do bodů: Program, Rozhodnutí, Úkoly a Otevřené otázky"),
        Locale::Da => ("Strukturér mødereferat", "Formatér noter til Dagsorden, Beslutninger, Handlingspunkter og Åbne spørgsmål"),
        Locale::Hu => ("Értekezleti jegyzőkönyv", "Jegyzetek rendezése: Napirend, Döntések, Teendők, Nyitott kérdések"),
        Locale::No => ("Strukturer møtereferat", "Formater rå notater til Agenda, Beslutninger, Tiltak og Åpne spørsmål"),
        Locale::Sv => ("Strukturera mötesanteckningar", "Formatera anteckningar till Agenda, Beslut, Åtgärder och Öppna frågor"),
        Locale::Th => ("จัดโครงสร้างรายงานการประชุม", "จัดระเบียบบันทึกเป็น วาระ มติที่ประชุม งานที่ต้องทำ และคำถามค้างคา"),
        Locale::Tr => ("Toplantı Tutanağını Düzenle", "Ham notları Gündem, Kararlar, Eylemler ve Açık Sorular şeklinde yapılandır"),
    }
}

const fn meta_synthesize_brief(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::En => ("Executive Synthesis Brief", "Distill multiple notes into a structured executive brief with citations"),
        Locale::ZhCn => ("多笔记综合简报", "将多篇笔记提炼为带引用来源的结构化管理简报"),
        Locale::ZhTw => ("多筆記綜合簡報", "將多篇筆記提煉為附帶引用來源的結構化管理簡報"),
        Locale::Ja => ("複数ノートの統合ブリーフ", "複数のノートを引用付きのエグゼクティブブリーフに統合します"),
        Locale::Ko => ("다중 노트 종합 브리프", "여러 노트를 출처 인용이 포함된 구조화된 핵심 브리프로 통합합니다"),
        Locale::De => ("Kompakte Gesamtsynthese", "Mehrere Notizen zu einem strukturierten Briefing mit Quellenangaben verdichten"),
        Locale::Fr => ("Synthèse exécutive", "Condenser plusieurs notes en note de synthèse structurée avec citations"),
        Locale::Es => ("Síntesis ejecutiva", "Condensar varias notas en un informe ejecutivo estructurado con citas"),
        Locale::It => ("Sintesi esecutiva", "Condensa più note in un briefing strutturato con riferimenti alle fonti"),
        Locale::Nl => ("Overzichtssynthese opstellen", "Bundel meerdere notities tot een gestructureerd overzicht met bronvermelding"),
        Locale::PtBr => ("Síntese executiva", "Condensar várias notas em um resumo executivo estruturado com citações"),
        Locale::PtPt => ("Síntese executiva", "Condensar várias notas num resumo executivo estruturado com citações"),
        Locale::Ru => ("Сводный аналитический отчёт", "Объединить несколько заметок в структурированную сводку со ссылками"),
        Locale::Pl => ("Podsumowanie syntetyczne", "Połącz wiele notatek w uporządkowane opracowanie z odnośnikami do źródeł"),
        Locale::Cs => ("Souhrnná syntéza poznámek", "Spojit více poznámek do strukturovaného přehledu s citacemi zdrojů"),
        Locale::Da => ("Sammenfattende brief", "Sammenfat flere noter til en struktureret brief med kildehenvisninger"),
        Locale::Hu => ("Vezetői összefoglaló", "Több jegyzet egyesítése forráshivatkozásokkal ellátott összefoglalóba"),
        Locale::No => ("Helhetlig sammendrag", "Sammenfatt flere notater til et strukturert notat med kildehenvisninger"),
        Locale::Sv => ("Sammanfattande brief", "Sammanställ flera anteckningar till en strukturerad översikt med källhänvisningar"),
        Locale::Th => ("บทสรุปสังเคราะห์จากหลายบันทึก", "รวบรวมหลายบันทึกเป็นบทสรุปเชิงบริหารพร้อมการอ้างอิงแหล่งที่มา"),
        Locale::Tr => ("Yönetici Özeti Sentezi", "Birden çok notu kaynak atıflarıyla yapılandırılmış yönetici özetine dönüştür"),
    }
}
