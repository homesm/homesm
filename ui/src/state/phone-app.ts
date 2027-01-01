/** The page runs inside the phone app, whose web view names itself so. */
export const inPhoneApp = () => /\bhomesm-android\//.test(navigator.userAgent);
