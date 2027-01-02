# The groups of people a law names a day for, in English.
GROUPS = {
'catholic':"Catholic community",'protestant':"Protestant community",
'orthodox':"Orthodox community",'islamic':"Muslim community",
'hebrew':"Jewish community",'hindu':"Hindu community",'christian':"Christian community",
'armenian':"Armenian community",'albanian':"Albanian community",'bosnian':"Bosniak community",
'roma':"Roma community",'serbian':"Serbian community",'turkish':"Turkish community",'vlach':"Vlach community",
'sabian':"Mandaean community",'yazidi':"Yazidi community",
'armed_forces':"Armed forces",
}

# The groups in the first language of the countries that have them.
GROUPS_IN = {
'es': {'armenian':'comunidad armenia','hebrew':'comunidad judía','islamic':'comunidad musulmana'},
'ar': {'catholic':'الكاثوليك','christian':'المسيحيون','hebrew':'اليهود','orthodox':'الأرثوذكس','sabian':'الصابئة المندائيون','yazidi':'الإيزيديون','islamic':'المسلمون'},
'cnr': {'catholic':'katolici','hebrew':'Jevreji','islamic':'muslimani','orthodox':'pravoslavci'},
'mk': {'albanian':'Албанци','bosnian':'Бошњаци','catholic':'католици','hebrew':'Евреи','islamic':'муслимани','orthodox':'православни','roma':'Роми','serbian':'Срби','turkish':'Турци','vlach':'Власи'},
'th': {'armed_forces':'กองทัพ'},
}
# English names of days the source names only in their own language.
EN_FIX = {
"Fête de l'Indépendance Nationale":"National Independence Day","Nouvel An":"New Year's Day","Commémoration de la Bataille de Vertières":"Commemoration of the Battle of Vertières","Jour des Forces Armées":"Armed Forces Day",
"Darba svētki":"Labor Day","Latvijas Republikas Satversmes sapulces sasaukšanas diena":"Convocation of the Constituent Assembly of the Republic of Latvia",
"गोवर्धन पूजा":"Govardhan Puja","म्ह पूजा":"Mha Puja","國父逝世紀念日":"Dr. Sun Yat-sen Memorial Day","植樹節":"Arbor Day",
"วันชาติ":"National Day","วันแม่แห่งชาติ":"National Mother's Day","วันพ่อแห่งชาติ":"National Father's Day","ชดเชยวันพ่อแห่งชาติ":"National Father's Day (observed)",
"วันเฉลิมพระชนมพรรษาพระบาทสมเด็จพระปรมินทรมหาภูมิพลอดุลยเดช บรมนาถบพิตร":"King Bhumibol Adulyadej's Birthday","ชดเชยวันเฉลิมพระชนมพรรษาพระบาทสมเด็จพระปรมินทรมหาภูมิพลอดุลยเดช บรมนาถบพิตร":"King Bhumibol Adulyadej's Birthday (observed)",
"วันเฉลิมพระชนมพรรษาสมเด็จพระนางเจ้าสิริกิติ์ พระบรมราชินีนาถ":"Queen Sirikit's Birthday","ชดเชยวันเฉลิมพระชนมพรรษาสมเด็จพระนางเจ้าสิริกิติ์ พระบรมราชินีนาถ":"Queen Sirikit's Birthday (observed)",
"วันคล้ายวันเฉลิมพระชนมพรรษาพระบาทสมเด็จพระปรมินทรมหาภูมิพลอดุลยเดช บรมนาถบพิตร":"Anniversary of the Birthday of King Bhumibol Adulyadej",
"วันเฉลิมพระชนมพรรษาสมเด็จพระบรมราชชนนีพันปีหลวง":"Queen Mother Sirikit's Birthday","ชดเชยวันเฉลิมพระชนมพรรษาสมเด็จพระบรมราชชนนีพันปีหลวง":"Queen Mother Sirikit's Birthday (observed)",
"วันคล้ายวันเฉลิมพระชนมพรรษาพระบาทสมเด็จพระบรมชนกาธิเบศร มหาภูมิพลอดุลยเดชมหาราช บรมนาถบพิตร":"Anniversary of the Birthday of King Bhumibol Adulyadej the Great",
"ชดเชยวันคล้ายวันเฉลิมพระชนมพรรษาพระบาทสมเด็จพระบรมชนกาธิเบศร มหาภูมิพลอดุลยเดชมหาราช บรมนาถบพิตร":"Anniversary of the Birthday of King Bhumibol Adulyadej the Great (observed)",
"วันคล้ายวันพระราชสมภพสมเด็จพระนางเจ้าสิริกิติ์ พระบรมราชินีนาถ พระบรมราชชนนีพันปีหลวง":"Anniversary of the Birthday of Queen Mother Sirikit",
"ชดเชยวันคล้ายวันพระราชสมภพสมเด็จพระนางเจ้าสิริกิติ์ พระบรมราชินีนาถ พระบรมราชชนนีพันปีหลวง":"Anniversary of the Birthday of Queen Mother Sirikit (observed)",
}
# Mother's Day and Father's Day, by hand: rule -> countries. Days people keep, never days off.
MOTHER = {
"2nd sun in may":"AT AU BB BD BE BM BN BR BS BZ CA CH CL CO CY CZ DE DK EC EE FI GH GR HK HN HR IN IS IT JM JP KE KH LK LV LI MM MO MT MY NA NL NZ PE PH PK PR SG SK TR TT TW TZ UA UG US UY VE ZA ZM ZW VI GU",
"1st sun in may":"HU LT PT ES RO MZ AO CV","2nd sun in feb":"NO","2nd sun in jun":"LU","last sun in may":"SE DO HT MA TN SN CI CM MG ML DZ",
"last sun in may; if easter +49 then +7":"FR MC RE GP MQ GF YT NC PF","easter -21":"GB IE IM JE GG NG",
"03-21":"EG JO LB SA IQ KW BH QA AE OM YE LY PS SD","03-25":"SI","05-26":"PL","3rd sun in sep":"KZ","05-10":"MX GT SV","05-27":"BO","05-30":"NI","05-15":"PY","3rd sun in oct":"AR","12-22":"ID","05-08":"KR","3rd sun in may":"",
}
FATHER = {
"3rd sun in jun":"US CA GB IE FR NL SK HU UA JP IN PH SG MY ZA MX AR CL CO PE EC VE GR CY TR HK MT PK CZ PR JM TT BB BS BM GI IM JE GG MO MC PA PY CR KE GH",
"1st sun in jun":"CH LT","2nd sun in jun":"AT BE","easter +39":"DE","06-05":"DK","2nd sun in nov":"EE FI IS NO SE","03-19":"IT ES PT HR BO LI SM AD AO MZ","2nd sun in sep":"LV","1st sun in oct":"LU","06-23":"PL","2nd sun in may":"RO",
"1st sun in sep":"AU NZ PG FJ","2nd sun in aug":"BR WS","08-08":"TW","11-12":"ID","06-17":"GT SV","06-23 ":"NI",
}
PARENTS = {'mother':("Mother's Day",{"de":"Muttertag","sl":"Materinski dan","uk":"День матері","fr":"Fête des mères","es":"Día de la Madre","pt":"Dia das Mães","it":"Festa della mamma","nl":"Moederdag","da":"Mors dag","sv":"Mors dag","no":"Morsdag","nb":"Morsdag","fi":"Äitienpäivä","et":"Emadepäev","lv":"Mātes diena","lt":"Motinos diena","pl":"Dzień Matki","cs":"Den matek","sk":"Deň matiek","hu":"Anyák napja","ro":"Ziua Mamei","hr":"Majčin dan","el":"Γιορτή της Μητέρας","tr":"Anneler Günü","ru":"День матери","be":"Дзень маці","kk":"Аналар күні","ar":"عيد الأم","ja":"母の日","ko":"어버이날","zh":"母親節","id":"Hari Ibu","is":"Mæðradagurinn","lb":"Mammendag","ms":"Hari Ibu"}),
'father':("Father's Day",{"de":"Vatertag","sl":"Očetovski dan","uk":"День батька","fr":"Fête des pères","es":"Día del Padre","pt":"Dia dos Pais","it":"Festa del papà","nl":"Vaderdag","da":"Fars dag","sv":"Fars dag","no":"Farsdag","nb":"Farsdag","fi":"Isänpäivä","et":"Isadepäev","lv":"Tēva diena","lt":"Tėvo diena","pl":"Dzień Ojca","cs":"Den otců","sk":"Deň otcov","hu":"Apák napja","ro":"Ziua Tatălui","hr":"Dan očeva","el":"Γιορτή του Πατέρα","tr":"Babalar Günü","ja":"父の日","zh":"父親節","id":"Hari Ayah","is":"Feðradagurinn","lb":"Pappendag","ms":"Hari Bapa"})}
